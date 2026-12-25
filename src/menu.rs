//! The new tab dropdown, built from `newTabMenu`.

use crate::actions::{Action, Body};
use crate::settings::{Settings, arr};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, PartialEq)]
pub enum Entry {
    Separator,
    Profile { guid: String, name: String, icon: Option<String>, position: usize },
    Command { name: String, action: Action },
    Folder { name: String, entries: Vec<Entry> },
}

pub fn build(s: &Settings) -> Vec<Entry> {
    // Profiles named anywhere are left out of "remainingProfiles"
    let mut used = HashSet::new();
    collect(s, &s.globals.new_tab_menu, &mut used);
    entries(s, &s.globals.new_tab_menu, &used)
}

fn matching<'a>(s: &'a Settings, v: &'a Value) -> impl Iterator<Item = &'a crate::settings::Profile> {
    s.visible_profiles().filter(move |p| {
        let test = |k: &str, have: Option<&str>| v.get(k).and_then(Value::as_str).map(|want| have == Some(want));
        let tests = [test("name", Some(&p.name)), test("commandline", p.commandline.as_deref()), test("source", p.source.as_deref())];
        tests.iter().any(Option::is_some) && tests.iter().flatten().all(|t| *t)
    })
}

fn collect(s: &Settings, list: &[Value], used: &mut HashSet<String>) {
    for v in list {
        match v["type"].as_str() {
            Some("profile") => {
                used.extend(v["profile"].as_str().and_then(|k| s.find_profile(k)).map(|p| p.guid.clone()));
            }
            Some("matchProfiles") => used.extend(matching(s, v).map(|p| p.guid.clone())),
            Some("folder") => collect(s, &arr(v, "entries").cloned().collect::<Vec<_>>(), used),
            _ => {}
        }
    }
}

fn entries(s: &Settings, list: &[Value], used: &HashSet<String>) -> Vec<Entry> {
    let item = |p: &crate::settings::Profile, icon: Option<&str>| Entry::Profile {
        guid: p.guid.clone(),
        name: p.name.clone(),
        icon: icon.map(String::from).or(p.icon.clone()),
        position: s.visible_profiles().position(|q| q.guid == p.guid).unwrap_or(usize::MAX),
    };
    let mut out = vec![];
    for v in list {
        match v["type"].as_str() {
            Some("separator") => out.push(Entry::Separator),
            Some("profile") => {
                out.extend(v["profile"].as_str().and_then(|k| s.find_profile(k)).filter(|p| !p.hidden).map(|p| item(p, v["icon"].as_str())))
            }
            Some("remainingProfiles") => out.extend(s.visible_profiles().filter(|p| !used.contains(&p.guid)).map(|p| item(p, None))),
            Some("matchProfiles") => out.extend(matching(s, v).map(|p| item(p, None))),
            Some("action") => {
                if let Some(c) = s.actions.commands.iter().find(|c| v["id"] == c.id.as_str())
                    && let Body::Run(a) = &c.body
                {
                    out.push(Entry::Command { name: c.name.clone(), action: a.clone() });
                }
            }
            Some("folder") => {
                let sub = entries(s, &arr(v, "entries").cloned().collect::<Vec<_>>(), used);
                if sub.is_empty() && v["allowEmpty"] != true {
                    continue;
                }
                if v["inline"] == "auto" && sub.len() == 1 {
                    out.extend(sub);
                } else {
                    out.push(Entry::Folder { name: v["name"].as_str().unwrap_or("Folder").into(), entries: sub });
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_matches_and_remaining() {
        let s = Settings::from_text(
            "/x".into(),
            r#"{ "profiles": { "list": [ { "name": "A" }, { "name": "B", "source": "S" }, { "name": "C" }, { "name": "D" }, { "name": "H", "hidden": true } ] },
                 "newTabMenu": [ { "type": "profile", "profile": "C" }, { "type": "separator" },
                   { "type": "folder", "name": "F", "entries": [ { "type": "matchProfiles", "source": "S" }, { "type": "action", "id": "Terminal.FindText" } ] },
                   { "type": "folder", "name": "empty", "entries": [] }, { "type": "remainingProfiles" } ] }"#.into(),
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        fn show(e: &[Entry]) -> String {
            e.iter()
                .map(|e| match e {
                    Entry::Separator => "-".into(),
                    Entry::Profile { name, position, .. } => format!("{name}{position}"),
                    Entry::Command { name, .. } => format!("!{name}"),
                    Entry::Folder { name, entries } => format!("{name}[{}]", show(entries)),
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
        assert_eq!(show(&build(&s)), "C2 - F[B1 !Find] A0 D3");
    }
}
