//! `wt`-compatible command line: `sashlight [window options] [subcommand [options]] [; subcommand ...]`.

use crate::actions::Action;
use serde_json::{Map, Value, json};

pub const HELP: &str = "\
Sashlight, a terminal for Linux in the style of Windows Terminal

Usage: sashlight [options] [command [command options]] [; command ...]
Separate commands with a ';' argument. In a shell, quote it: sashlight nt \\; sp -V

Options:
  -w, --window <id|name>   Run in a window: 0 = last used, new or -1 = a new one, or any name
  -M, --maximized          Start maximized
  -F, --fullscreen         Start fullscreen
  -f, --focus              Start in focus mode (no tabs)
      --quake              Show or hide the drop-down window (bind this to a key)
      --pos <x,y>          Window position (X11 only; Wayland doesn't allow it)
      --size <cols,rows>   Window size in cells
  -e, --execute <command>  Run a command in a window of its own, with everything that follows as its arguments
      --hold               With -e: keep the window open when the command ends
  -T, --title <title>      With -e: the title, until the command sets one
      --working-directory <dir>
      --app-id <id>        What the desktop knows the window as, for its rules
  -h, --help               Show this help
  -v, --version            Show the version

Commands:
  new-tab, nt              Open a tab (the default command)
  split-pane, sp           Split the focused pane
      -H, --horizontal     New pane below
      -V, --vertical       New pane to the right
      -s, --size <0..1>    Share of the parent pane to use
      -D, --duplicate      Use the focused pane's profile
  focus-tab, ft            -t <index>, -n (next) or -p (previous)
  move-focus, mf           left|right|up|down|previous|nextInOrder
  move-pane, mp            -t <tab index>
  swap-pane                left|right|up|down
  focus-pane, fp           -t <pane number>
  x-save                   Save a command line as a snippet
      -n, --name <name>
      -k, --keychord <keys>  Such as ctrl+alt+s

Options for new-tab and split-pane:
  -p, --profile <name|guid>
  -d, --startingDirectory <dir>
      --title <title>
      --tabColor <#rrggbb>
      --colorScheme <name>
      --suppressApplicationTitle
  [command line]           Everything left over is run instead of the profile's shell
";

#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    pub window: Option<String>,
    pub maximized: bool,
    pub fullscreen: bool,
    pub focus: bool,
    pub quake: bool,
    pub pos: Option<String>,
    pub size: Option<(usize, usize)>,
    pub app_id: Option<String>,
    /// A window started by another program, for one thing only. It isn't reopened later.
    pub temporary: bool,
    /// Empty when no subcommand was given at all.
    pub actions: Vec<Action>,
}

pub enum Parsed {
    Run(Cli),
    Print(String),
}

pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "-_./:=@%+,".contains(c)) {
        s.into()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Split a command line the way a POSIX shell would, without running one.
pub fn split_words(s: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut has) = (vec![], String::new(), false);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                has = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err("unbalanced ' in command line".into()),
                    }
                }
            }
            '"' => {
                has = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => cur.push(c),
                            Some(c) => cur.extend(['\\', c]),
                            None => return Err("unbalanced \" in command line".into()),
                        },
                        Some(c) => cur.push(c),
                        None => return Err("unbalanced \" in command line".into()),
                    }
                }
            }
            '\\' => {
                has = true;
                cur.extend(it.next());
            }
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                has = true;
                cur.push(c);
            }
        }
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// The way that other programs start any terminal: `-e` with a command, after options that most
/// terminals have. `None` if this isn't that.
fn parse_launch(args: &[String], cwd: Option<&str>) -> Option<Result<Cli, String>> {
    let mut cli = Cli { temporary: true, ..Default::default() };
    let (mut o, mut hold, mut ours) = (Map::new(), false, false);
    let mut it = args.iter();
    let mut command = None;
    while let Some(a) = it.next() {
        let (name, attached) = match a.split_once('=').filter(|_| a.starts_with("--")) {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (a.as_str(), None),
        };
        ours |= attached.is_some();
        match (name, &attached) {
            ("-e" | "--execute", None) => {
                command = Some(it.by_ref().cloned().collect::<Vec<_>>());
                continue;
            }
            ("--hold", None) => (hold, ours) = (true, true),
            ("-M" | "--maximized", None) => cli.maximized = true,
            ("-F" | "--fullscreen", None) => cli.fullscreen = true,
            ("-f" | "--focus", None) => cli.focus = true,
            (
                "-T"
                | "--title"
                | "--app-id"
                | "--class"
                | "--working-directory"
                | "-d"
                | "--startingDirectory"
                | "-p"
                | "--profile"
                | "-w"
                | "--window",
                _,
            ) => {
                ours |= matches!(name, "-T" | "--app-id" | "--class" | "--working-directory");
                let Some(v) = attached.or_else(|| it.next().cloned()) else { return ours.then(|| Err(format!("{name} needs a value"))) };
                match name {
                    "-T" | "--title" => drop(o.insert("tabTitle".into(), v.into())),
                    "--app-id" | "--class" => cli.app_id = Some(v),
                    "-p" | "--profile" => drop(o.insert("profile".into(), v.into())),
                    "-w" | "--window" => cli.window = Some(v),
                    _ => drop(o.insert("startingDirectory".into(), absolute(&v, cwd).into())),
                }
            }
            _ => return None,
        }
    }
    if let Some(words) = command {
        let line = match &words[..] {
            [] => return Some(Err("-e needs a command".into())),
            // Some programs give a line for the shell as one argument
            [one] if one.contains(|c: char| c.is_whitespace() || ";|&<>$`".contains(c)) && !std::path::Path::new(one).exists() => {
                format!("/bin/sh -c {}", quote(one))
            }
            all => all.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "),
        };
        o.insert("commandline".into(), line.into());
        o.insert("closeOnExit".into(), if hold { "never" } else { "always" }.into());
        let program = words[0].split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("");
        o.entry("tabTitle").or_insert(program.into());
    } else if !ours {
        return None;
    }
    if let Some(c) = cwd
        && !o.contains_key("startingDirectory")
        && !o.contains_key("profile")
    {
        o.insert("startingDirectory".into(), c.into());
    }
    cli.temporary = cli.window.is_none() && (o.contains_key("commandline") || cli.app_id.is_some());
    cli.actions.push(Action { name: "newTab".into(), args: o });
    Some(Ok(cli))
}

pub fn parse(args: &[String], cwd: Option<&str>) -> Result<Parsed, String> {
    if let Some(cli) = parse_launch(args, cwd) {
        return cli.map(Parsed::Run);
    }
    let mut cli = Cli::default();
    let mut groups: Vec<Vec<String>> = vec![vec![]];
    for a in args {
        if a == ";" {
            groups.push(vec![]);
        } else if let Some(head) = a.strip_suffix(';').filter(|h| !h.ends_with('\\')) {
            groups.last_mut().unwrap().push(head.into());
            groups.push(vec![]);
        } else {
            groups.last_mut().unwrap().push(a.replace("\\;", ";"));
        }
    }
    for (gi, g) in groups.iter().enumerate() {
        let mut it = g.iter().map(String::as_str).peekable();
        if gi == 0 {
            while let Some(&a) = it.peek() {
                let val = |it: &mut std::iter::Peekable<_>| -> Result<String, String> {
                    Iterator::next(it);
                    it.peek().map(|s: &&str| s.to_string()).ok_or(format!("{a} needs a value"))
                };
                match a {
                    "-h" | "--help" | "/?" => return Ok(Parsed::Print(HELP.into())),
                    "-v" | "--version" => return Ok(Parsed::Print(format!("sashlight {}\n", env!("CARGO_PKG_VERSION")))),
                    "-w" | "--window" => cli.window = Some(val(&mut it)?),
                    "-M" | "--maximized" => cli.maximized = true,
                    "-F" | "--fullscreen" => cli.fullscreen = true,
                    "-f" | "--focus" => cli.focus = true,
                    "--quake" => cli.quake = true,
                    "--pos" => cli.pos = Some(val(&mut it)?),
                    "--size" => {
                        let v = val(&mut it)?;
                        let p = v.split_once(',').and_then(|(c, r)| Some((c.trim().parse().ok()?, r.trim().parse().ok()?)));
                        cli.size = Some(p.ok_or("--size takes columns,rows")?);
                    }
                    _ => break,
                }
                it.next();
            }
        }
        if it.peek().is_none() {
            if gi > 0 {
                cli.actions.push(Action::simple("newTab"));
            }
            continue;
        }
        cli.actions.push(subcommand(&mut it, cwd)?);
    }
    if cli.quake && cli.window.as_deref().is_some_and(|w| w != crate::quake::NAME) {
        return Err("--quake always uses its own window, so it can't be combined with -w".into());
    }
    Ok(Parsed::Run(cli))
}

fn subcommand<'a>(it: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>, cwd: Option<&str>) -> Result<Action, String> {
    let first = *it.peek().unwrap();
    let name = match first {
        "new-tab" | "nt" => "newTab",
        "split-pane" | "sp" => "splitPane",
        "focus-tab" | "ft" => "focusTab",
        "move-focus" | "mf" => "moveFocus",
        "swap-pane" => "swapPane",
        "move-pane" | "mp" => "movePane",
        "focus-pane" | "fp" => "focusPane",
        "x-save" => "saveSnippet",
        _ => "",
    };
    if !name.is_empty() {
        it.next();
    }
    let mut o = Map::new();
    let need = |flag: &str, v: Option<&'a str>| v.map(String::from).ok_or(format!("{flag} needs a value"));
    match name {
        "focusTab" => match it.next() {
            Some("-n" | "--next") => Ok(Action::simple("nextTab")),
            Some("-p" | "--previous") => Ok(Action::simple("prevTab")),
            Some("-t" | "--target") => {
                let i: u32 = need("-t", it.next())?.parse().map_err(|_| "-t takes a tab index")?;
                Ok(Action::new("switchToTab", json!({ "index": i })))
            }
            _ => Err("focus-tab needs -t <index>, -n or -p".into()),
        },
        "moveFocus" | "swapPane" => {
            let d = it.next().ok_or(format!("{first} needs a direction"))?;
            if !["left", "right", "up", "down", "previous", "nextInOrder", "previousInOrder", "first"].contains(&d) {
                return Err(format!("{first}: unknown direction \"{d}\""));
            }
            Ok(Action::new(name, json!({ "direction": d })))
        }
        "movePane" | "focusPane" => {
            if !matches!(it.next(), Some("-t" | "--tab" | "--target")) {
                return Err(format!("{first} needs -t <number>"));
            }
            let i: u32 = need("-t", it.next())?.parse().map_err(|_| "-t takes a number")?;
            Ok(Action::new(name, json!({ if name == "movePane" { "index" } else { "id" }: i })))
        }
        "saveSnippet" => {
            while let Some(a) = it.next_if(|a| a.starts_with('-') && *a != "--") {
                match a {
                    "-n" | "--name" => o.insert("name".into(), need(a, it.next())?.into()),
                    "-k" | "--keychord" => {
                        let k = need(a, it.next())?;
                        crate::actions::Chord::parse(&k)?;
                        o.insert("keyChord".into(), k.into())
                    }
                    _ => return Err(format!("unknown option \"{a}\" (see --help)")),
                };
            }
            it.next_if(|a| *a == "--");
            let c = join(it.map(String::from).collect()).ok_or("x-save needs a command line to save")?;
            o.insert("commandline".into(), c.into());
            Ok(Action { name: name.into(), args: o })
        }
        _ => {
            let split = name == "splitPane";
            let mut rest: Vec<String> = vec![];
            while let Some(a) = it.next() {
                let mut set = |k: &str, v: Value| {
                    o.insert(k.into(), v);
                };
                match a {
                    "-p" | "--profile" => set("profile", need(a, it.next())?.into()),
                    "-d" | "--startingDirectory" => set("startingDirectory", absolute(&need(a, it.next())?, cwd).into()),
                    "--title" => set("tabTitle", need(a, it.next())?.into()),
                    "--tabColor" => {
                        let c = need(a, it.next())?;
                        crate::settings::Color::parse(&c).ok_or("--tabColor takes a color like #1E90FF")?;
                        set("tabColor", c.into());
                    }
                    "--colorScheme" => set("colorScheme", need(a, it.next())?.into()),
                    "--suppressApplicationTitle" => set("suppressApplicationTitle", true.into()),
                    "-H" | "--horizontal" if split => set("split", "down".into()),
                    "-V" | "--vertical" if split => set("split", "right".into()),
                    "-D" | "--duplicate" if split => set("splitMode", "duplicate".into()),
                    "-s" | "--size" if split => {
                        let f: f64 = need(a, it.next())?.parse().map_err(|_| "--size takes a number between 0 and 1")?;
                        if !(f > 0.0 && f < 1.0) {
                            return Err("--size takes a number between 0 and 1".into());
                        }
                        set("size", f.into());
                    }
                    "--" => {
                        rest.extend(it.by_ref().map(String::from));
                    }
                    a if a.starts_with('-') => return Err(format!("unknown option \"{a}\" (see --help)")),
                    a => {
                        rest.push(a.into());
                        rest.extend(it.by_ref().map(String::from));
                    }
                }
            }
            if let Some(c) = join(rest) {
                o.insert("commandline".into(), c.into());
            }
            if let Some(c) = cwd
                && !o.contains_key("startingDirectory")
                && !o.contains_key("profile")
            {
                o.insert("startingDirectory".into(), c.into());
            }
            Ok(Action { name: if split { "splitPane" } else { "newTab" }.into(), args: o })
        }
    }
}

/// One argument is a command line already; several are words to keep apart.
fn join(mut words: Vec<String>) -> Option<String> {
    match words.len() {
        0 => None,
        1 => words.pop(),
        _ => Some(words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ")),
    }
}

fn absolute(d: &str, cwd: Option<&str>) -> String {
    match cwd {
        Some(c) if !d.starts_with(['/', '~', '$']) => std::path::Path::new(c).join(d).to_string_lossy().into_owned(),
        _ => d.into(),
    }
}

/// Whether a command line starts with the program itself, by our name or Windows Terminal's.
fn is_program(word: &str) -> bool {
    ["wt", "sashlight"].contains(&word)
}

/// Parse a `wt` action's command line.
pub fn parse_line(line: &str) -> Result<Vec<Action>, String> {
    let words = split_words(line)?;
    let skip = usize::from(words.first().is_some_and(|w| is_program(w)));
    match parse(&words[skip..], None)? {
        Parsed::Run(c) if c.actions.is_empty() => Ok(vec![Action::simple("newTab")]),
        Parsed::Run(c) => Ok(c.actions),
        Parsed::Print(_) => Err("that option only works from a shell".into()),
    }
}

/// The arguments in a `wt` action's command line, if it says which window it is for.
pub fn for_window(line: &str) -> Option<Vec<String>> {
    let mut words = split_words(line).ok()?;
    if words.first().is_some_and(|w| is_program(w)) {
        words.remove(0);
    }
    matches!(parse(&words, None), Ok(Parsed::Run(c)) if c.window.is_some() || c.quake).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> Cli {
        match parse(&split_words(s).unwrap(), Some("/work")).unwrap_or_else(|e| panic!("{s}: {e}")) {
            Parsed::Run(c) => c,
            _ => panic!(),
        }
    }

    #[test]
    fn starting_a_command_as_other_programs_do() {
        let words = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let go = |a: &[&str]| match parse(&words(a), Some("/work")) {
            Ok(Parsed::Run(c)) => c,
            Ok(_) => panic!("{a:?}"),
            Err(e) => panic!("{a:?}: {e}"),
        };
        // Arguments arrive exactly as they were given, even ones that mean something to us
        let args = ["prog", "a b", ";", "it's", "", "$HOME", "x\\;", "-e", "--title", "nt;", "\n"];
        let c = go(&[&["-e"], &args[..]].concat());
        assert!(c.temporary && c.window.is_none() && c.actions.len() == 1);
        assert_eq!(split_words(c.actions[0].str("commandline").unwrap()).unwrap(), args);
        assert_eq!(c.actions[0].str("closeOnExit"), Some("always"));
        assert_eq!((c.actions[0].str("tabTitle"), c.actions[0].str("startingDirectory")), (Some("prog"), Some("/work")));

        for form in [
            &["--app-id=org.x", "--title=A b", "--working-directory=/tmp", "--hold", "-e", "htop"][..],
            &["--class", "org.x", "-T", "A b", "-d", "/tmp", "--hold", "--execute", "htop"],
        ] {
            let c = go(form);
            assert_eq!((c.app_id.as_deref(), c.temporary), (Some("org.x"), true));
            let want = json!({ "action": "newTab", "tabTitle": "A b", "startingDirectory": "/tmp", "commandline": "htop", "closeOnExit": "never" });
            assert_eq!(c.actions[0].to_json(), want);
        }
        // One argument may be a line for the shell
        let c = go(&["-e", "echo hi; read"]);
        assert_eq!(split_words(c.actions[0].str("commandline").unwrap()).unwrap(), ["/bin/sh", "-c", "echo hi; read"]);
        assert_eq!(c.actions[0].str("tabTitle"), Some("echo"));
        // Just a shell in a folder is like any other window
        let c = go(&["--working-directory=/tmp"]);
        assert!(!c.temporary && c.actions[0].str("startingDirectory") == Some("/tmp"));
        assert_eq!(go(&["-w", "0", "-e", "htop"]).window.as_deref(), Some("0"));
        // An option of the command isn't ours
        assert_eq!(go(&["nt", "ls", "-e", "x"]).actions[0].str("commandline"), Some("ls -e x"));
        for bad in [&["-e"][..], &["--app-id"], &["--hold", "-T"], &["--nope=1", "-e", "x"]] {
            assert!(parse(&words(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn quake_window() {
        let c = run("--quake");
        assert!(c.quake && c.actions.is_empty());
        assert_eq!(run("--quake nt htop").actions.len(), 1);
        assert!(run("-w _quake --quake").quake);
        assert!(parse(&["-w".into(), "0".into(), "--quake".into()], None).is_err());
    }

    #[test]
    fn chained_commands() {
        let c = run("-w 0 --size 100,40 nt -p Bash --title 'my tab' ; split-pane -V -s .3 -d src htop -d 5 ; ft -t 1; mf left");
        assert_eq!(c.window.as_deref(), Some("0"));
        assert_eq!(c.size, Some((100, 40)));
        assert_eq!(c.actions.len(), 4);
        assert_eq!(c.actions[0].to_json(), json!({ "action": "newTab", "profile": "Bash", "tabTitle": "my tab" }));
        assert_eq!(
            c.actions[1].to_json(),
            json!({ "action": "splitPane", "split": "right", "size": 0.3, "startingDirectory": "/work/src", "commandline": "htop -d 5" })
        );
        assert_eq!(c.actions[2].name, "switchToTab");
        assert_eq!(c.actions[3].str("direction"), Some("left"));
    }

    #[test]
    fn bare_command_line_and_quoting() {
        let c = run("vim 'a file.txt'");
        assert_eq!(c.actions[0].str("commandline"), Some("vim 'a file.txt'"));
        assert_eq!(c.actions[0].str("startingDirectory"), Some("/work"));
        assert!(run("-M").actions.is_empty());
        let nasty = ["it's", "a b", "", "$x;"];
        let line = nasty.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
        assert_eq!(split_words(&line).unwrap(), nasty);
    }

    #[test]
    fn saving_snippets() {
        let save = |s: &str| run(s).actions.remove(0);
        assert_eq!(
            save("x-save -n Hi -k ctrl+alt+h -- ls -la 'a b'"),
            Action::new("saveSnippet", json!({ "name": "Hi", "keyChord": "ctrl+alt+h", "commandline": "ls -la 'a b'" }))
        );
        assert_eq!(save("x-save \"ls | wc -l\"").str("commandline"), Some("ls | wc -l"));
        assert_eq!(save("x-save -- -x").str("commandline"), Some("-x"));
        for bad in ["x-save", "x-save -n", "x-save -k ctrl+nope ls", "x-save --what ls", "x-save -n a"] {
            assert!(parse(&split_words(bad).unwrap(), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn lines_can_be_meant_for_another_window() {
        assert_eq!(for_window("wt -w new nt -p 'a b'").unwrap(), ["-w", "new", "nt", "-p", "a b"]);
        assert!(for_window("sashlight --quake").is_some());
        assert!(for_window("nt htop -w 3").is_none() && for_window("-w").is_none() && for_window("").is_none());
    }

    #[test]
    fn errors() {
        for bad in ["ft", "sp -s 2", "nt -p", "nt --wat", "mf sideways", "--size big"] {
            assert!(parse(&split_words(bad).unwrap(), None).is_err(), "{bad}");
        }
        assert!(split_words("'oops").is_err());
    }
}
