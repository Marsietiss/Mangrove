//! The switch tables as a user sees them, written to files: the control
//! port's `list_switches` (order, names, variables, values at launch,
//! choices, live), the menu's table and the registry of `crate::perf`, the
//! menu's pages, the frame line's and `get_stats`' switch text, and the
//! refusal of an unknown switch.
//!
//! Only with `VICTORY_SWITCH_GOLDEN_OUT` naming a folder, and run alone in a
//! fresh process (values at launch: nothing set or changed before):
//!
//! ```text
//! VICTORY_SWITCH_GOLDEN_OUT=<dir> cargo test -p victory-gpu --lib dump_the_switch_tables -- --test-threads=1
//! ```
//!
//! The same code ran on the tree before the switch registry and after it:
//! its files are `tests/golden/switches/`, and the two runs' files must be
//! the same byte for byte. Without the variable it does nothing.

use std::fmt::Write as _;

use super::{Page, rows};
use crate::host::modmenu as menu;
use menu::json::Value;

fn tsv(fields: &[String]) -> String {
    fields.iter().map(|f| f.replace(['\t', '\n', '\r'], " ")).collect::<Vec<_>>().join("\t") + "\n"
}

#[test]
fn dump_the_switch_tables() {
    let Some(dir) = std::env::var_os("VICTORY_SWITCH_GOLDEN_OUT") else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();

    // The control port's list, as an agent reads it.
    let reply = menu::control::handle(r#"{"id":1,"cmd":"list_switches"}"#);
    let parsed = menu::json::parse(&reply).unwrap();
    let Some(Value::Arr(list)) = parsed.get("result") else { panic!("{reply}") };
    let mut port = String::from("# position\tname\tvar\tvalue at launch\tchoices\tlive\n");
    for (i, item) in list.iter().enumerate() {
        let text = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("?").to_string();
        let choices = match item.get("choices") {
            Some(Value::Arr(c)) => c.iter().map(|v| v.as_str().unwrap_or("?")).collect::<Vec<_>>().join(","),
            _ => "?".into(),
        };
        let live = matches!(item.get("live"), Some(Value::Bool(true)));
        port.push_str(&tsv(&[i.to_string(), text("name"), text("var"), text("value"), choices, live.to_string()]));
    }
    write("port-list.txt", port);
    write("port-list.json", reply);

    // The menu's table, every entry (shown or not).
    let mut table = String::from("# position\tname\tvar\tchoices\tshown at launch\tvalue at launch\n");
    for (i, s) in menu::SWITCHES.iter().enumerate() {
        table.push_str(&tsv(&[
            i.to_string(),
            s.name.into(),
            s.var.into(),
            s.choices.join(","),
            menu::shown(s.name).to_string(),
            menu::switch_value(s.name).unwrap_or_else(|| "?".into()),
        ]));
    }
    write("menu-table.txt", table);

    // The registry of `crate::perf`, in its order (the menu's Advanced page,
    // the frame line, `get_stats`).
    let mut perf = String::from("# position\tname\tvar\tchoices (first: default)\twhat\ttext at launch\n");
    for (i, l) in crate::perf::ALL.iter().enumerate() {
        perf.push_str(&tsv(&[i.to_string(), l.name.into(), l.var.into(), l.choices.join(","), l.what.into(), l.text()]));
    }
    write("perf-registry.txt", perf);

    // The frame line's switch list (after its heading) and `get_stats`'.
    let mut line = String::new();
    for l in crate::perf::ALL {
        let _ = write!(line, " {}={}", l.name, l.text());
    }
    let stats: Vec<String> = crate::perf::ALL.iter().map(|l| format!("{}={}", l.name, l.now_text())).collect();
    write("frame-line.txt", format!("live perf switches (PERFBIG/PERF7):{line}\nget_stats perf_switches: {}\n", stats.join(" ")));

    // The menu's pages that hold switches, row by row.
    let mut pages = String::new();
    for (name, page) in [
        ("Main", Page::Main),
        ("Game", Page::Game),
        ("Graphics", Page::Graphics),
        ("Presets", Page::Presets),
        ("Performance", Page::Performance),
        ("AdvancedPerformance", Page::AdvancedPerformance),
        ("Dev", Page::Dev),
    ] {
        for (i, (action, label)) in rows(page).into_iter().enumerate() {
            pages.push_str(&tsv(&[name.into(), i.to_string(), format!("{action:?}"), label]));
        }
    }
    write("menu-pages.txt", pages);

    // What an unknown switch is told.
    let refusal = menu::parse_change("nothing_such", "1").unwrap_err();
    let port_refusal = menu::control::handle(r#"{"id":2,"cmd":"set_switch","name":"nothing_such","value":"1"}"#);
    write("refusals.txt", format!("parse_change: {refusal}\nset_switch: {port_refusal}"));
}
