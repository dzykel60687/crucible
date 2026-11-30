//! `devtool notices`: write THIRD-PARTY-NOTICES.txt at the repository root, every third-party
//! component built into Crucible's programs with its licence and the licence texts found in its
//! package. The MIT, BSD and Apache licences require their notices to travel with the binaries,
//! so the installer ships this file (app/src-tauri/tauri.bundle.json). Run it after any
//! dependency change and commit the result.
//!
//! It lists the crates of the Windows build; give another target when the macOS and Linux ports
//! start.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const TARGET: &str = "x86_64-pc-windows-msvc";
/// The programs that are shipped. What they link is what the notices must cover; the tools,
/// the test plugin and the spike are not shipped.
const SHIPPED: [&str; 2] = ["crucible-app", "crucible-cli"];

fn clean(text: &str) -> String {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    t.lines().map(|l| l.trim_end_matches([' ', '\t'])).collect::<Vec<_>>().join("\n").trim().to_string()
}

pub fn run(root: &Path) -> Result<u8, String> {
    let out = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--filter-platform", TARGET, "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let meta: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let packages: HashMap<&str, &Value> = meta["packages"].as_array().into_iter().flatten().map(|p| (p["id"].as_str().unwrap_or(""), p)).collect();
    let nodes: HashMap<&str, &Value> = meta["resolve"]["nodes"].as_array().into_iter().flatten().map(|n| (n["id"].as_str().unwrap_or(""), n)).collect();
    let own: HashSet<&str> = meta["workspace_members"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();

    // Everything reachable from the shipped programs through normal dependencies: what gets
    // linked. Build-time tools (build scripts, bindgen) are not part of the programs.
    let mut linked = HashSet::new();
    let mut todo: Vec<&str> = packages.iter().filter(|(_, p)| SHIPPED.contains(&p["name"].as_str().unwrap_or(""))).map(|(id, _)| *id).collect();
    if todo.len() != SHIPPED.len() {
        return Err(format!("could not find all of {SHIPPED:?} in the workspace"));
    }
    while let Some(id) = todo.pop() {
        if !linked.insert(id) {
            continue;
        }
        for d in nodes.get(id).and_then(|n| n["deps"].as_array()).into_iter().flatten() {
            if d["dep_kinds"].as_array().into_iter().flatten().any(|k| k["kind"].is_null()) {
                todo.push(d["pkg"].as_str().unwrap_or(""));
            }
        }
    }
    let mut third: Vec<&Value> = linked.iter().filter(|id| !own.contains(*id)).filter_map(|id| packages.get(id).copied()).collect();
    let key = |p: &Value| (p["name"].as_str().unwrap_or("").to_lowercase(), p["version"].as_str().unwrap_or("").to_string());
    third.sort_by_key(|p| key(p));

    // Licence texts, each kept once however many crates carry the same one, in first-seen order.
    let mut texts: Vec<(String, Vec<String>)> = Vec::new();
    let mut add = |text: String, who: String| match texts.iter_mut().find(|(t, _)| *t == text) {
        Some((_, list)) if !list.contains(&who) => list.push(who),
        Some(_) => {}
        None => texts.push((text, vec![who])),
    };
    let mut bare = Vec::new();
    for p in &third {
        let dir = Path::new(p["manifest_path"].as_str().unwrap_or("")).parent().unwrap_or(Path::new("."));
        let mut files: BTreeSet<(String, std::path::PathBuf)> = BTreeSet::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_uppercase();
            if e.path().is_file() && ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"].iter().any(|s| name.starts_with(s)) {
                files.insert((name, e.path()));
            }
        }
        let who = format!("{} {}", p["name"].as_str().unwrap_or(""), p["version"].as_str().unwrap_or(""));
        if files.is_empty() {
            bare.push(who);
            continue;
        }
        for (_, f) in files {
            let t = clean(&std::fs::read_to_string(&f).unwrap_or_default());
            if !t.is_empty() {
                add(t, who.clone());
            }
        }
    }

    let rule_line = "=".repeat(78);
    let rule = rule_line.as_str();
    let mut s = String::new();
    let mut say = |line: &str| {
        s.push_str(line);
        s.push('\n');
    };
    for l in [
        "CRUCIBLE: THIRD-PARTY NOTICES",
        rule,
        "",
        "Crucible is free software under the GNU General Public License, version 3 or later",
        "(LICENSE.txt beside this file). Its source code is at",
        "https://github.com/dzykel60687/crucible",
        "",
        "The programs include the third-party components listed here. Each stays under its own",
        "licence, shown beside it; the texts follow in part 3. This file is generated by",
        "`devtool notices` (tools/devtool) and is not edited by hand.",
        "",
        rule,
        "1. COMPONENTS THAT ARE NOT RUST CRATES",
        rule,
        "",
        "Steinberg ASIO SDK 2.3.4 (host part)",
        "  (c) 2025 Steinberg Media Technologies GmbH. Used under the GNU General Public License",
        "  version 3, one of the two licences the SDK is offered under. Source: third-party/asiosdk",
        "  in the Crucible repository. ASIO is a trademark and software of Steinberg Media",
        "  Technologies GmbH.",
        "",
        "LAME (MP3 encoder, compiled in through the mp3lame-sys crate)",
        "  LGPL. Source: the mp3lame-sys crate's package, which carries LAME's C source.",
        "",
        "The Rust standard library",
        "  Copyright (c) The Rust Project Contributors. MIT OR Apache-2.0.",
        "  https://github.com/rust-lang/rust",
        "",
        "Inter typeface",
        "  SIL Open Font License 1.1. Notice and licence in part 3.",
        "",
        "JetBrains Mono typeface",
        "  SIL Open Font License 1.1. Notice and licence in part 3.",
        "",
        "@tauri-apps/api (compiled into the window)",
        "  Copyright (c) 2017 - Present Tauri Apps Contributors. Apache-2.0 OR MIT.",
        "  https://github.com/tauri-apps/tauri",
        "",
        rule,
    ] {
        say(l);
    }
    say(&format!("2. RUST CRATES ({})", third.len()));
    say(rule);
    say("");
    for p in &third {
        let name = p["name"].as_str().unwrap_or("");
        let where_ = p["repository"].as_str().map_or_else(|| format!("https://crates.io/crates/{name}"), String::from);
        say(&format!("{name} {}  |  {}  |  {where_}", p["version"].as_str().unwrap_or(""), p["license"].as_str().unwrap_or("")));
    }
    if !bare.is_empty() {
        say("");
        say("These crates ship no licence file in their package. Their licence is the one declared");
        say("above, and the standard texts of those licences are in part 3:");
        say(&format!("  {}", bare.join(", ")));
    }
    say("");
    say(rule);
    say("3. LICENCE TEXTS");
    say(rule);

    let mut section = |title: &str, text: &str| {
        say("");
        say(&"-".repeat(78));
        say(title);
        say(&"-".repeat(78));
        say("");
        say(text);
    };
    for f in ["Inter-OFL.txt", "JetBrainsMono-OFL.txt"] {
        let path = root.join("app/src/fonts").join(f);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        section(&format!("Typeface: {}", f.trim_end_matches("-OFL.txt")), &clean(&text));
    }
    let api = root.join("app/node_modules/@tauri-apps/api");
    for f in ["LICENSE-MIT", "LICENSE-APACHE-2.0"] {
        let path = api.join(f);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e} (run npm install in app/ first)", path.display()))?;
        add(clean(&text), "@tauri-apps/api".into());
    }
    // Longest lists first: the shared Apache-2.0 and MIT texts lead, one-crate notices follow.
    texts.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.1[0].cmp(&b.1[0])));
    for (text, who) in &texts {
        section(&format!("Used by: {}", who.join(", ")), text);
    }

    let file = root.join("THIRD-PARTY-NOTICES.txt");
    std::fs::write(&file, &s).map_err(|e| format!("{}: {e}", file.display()))?;
    println!("THIRD-PARTY-NOTICES.txt: {} crates, {} without a licence file, {} distinct texts, {} bytes", third.len(), bare.len(), texts.len(), s.len());
    Ok(0)
}
