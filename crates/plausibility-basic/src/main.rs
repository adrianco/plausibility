//! `plausibility-basic [--out DIR] [--check] [--case SLUG]`
//!
//! Writes `DIR/manifest.json` and one `DIR/<case>.json` trace per case
//! (default `docs/basic/traces`). With `--check`, compares instead of
//! writing and exits non-zero on any difference.

use plausibility_basic::{cases, trace};
use serde_json::json;
use std::path::PathBuf;

fn main() {
    let mut out = PathBuf::from("docs/basic/traces");
    let mut check = false;
    let mut only: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(args.next().expect("--out DIR")),
            "--check" => check = true,
            "--case" => only = Some(args.next().expect("--case SLUG")),
            "-h" | "--help" => {
                eprintln!("usage: plausibility-basic [--out DIR] [--check] [--case SLUG]");
                return;
            }
            x => panic!("unknown argument {x}"),
        }
    }
    std::fs::create_dir_all(&out).expect("output directory");
    let mut manifest = Vec::new();
    let mut differ = Vec::new();
    for case in cases::all() {
        if only.as_deref().is_some_and(|s| s != case.meta.slug) {
            continue;
        }
        let t = trace::run(&case);
        let o = &t["outcome"];
        eprintln!(
            "{:>4} {:<22} pass={} detected={} missed={} side={} false={}",
            case.meta.number,
            case.meta.slug,
            o["pass"],
            o["detected"].as_array().map_or(0, |a| a.len()),
            o["missed"],
            o["side_effects"].as_array().map_or(0, |a| a.len()),
            o["false_flags"].as_array().map_or(0, |a| a.len()),
        );
        manifest.push(json!({"meta": case.meta, "outcome": o}));
        let text = serde_json::to_string(&t).expect("trace") + "\n";
        let path = out.join(format!("{}.json", case.meta.slug));
        write_or_check(&path, &text, check, &mut differ);
    }
    if only.is_none() {
        let text =
            serde_json::to_string_pretty(&json!({"format": trace::FORMAT, "cases": manifest}))
                .expect("manifest")
                + "\n";
        write_or_check(&out.join("manifest.json"), &text, check, &mut differ);
    }
    if !differ.is_empty() {
        eprintln!("traces differ from the committed ones: {differ:?}");
        eprintln!("run `cargo run -p plausibility-basic --release` and review the diff");
        std::process::exit(1);
    }
}

fn write_or_check(path: &std::path::Path, text: &str, check: bool, differ: &mut Vec<String>) {
    if check {
        if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
            differ.push(path.display().to_string());
        }
    } else {
        std::fs::write(path, text).expect("write trace");
    }
}
