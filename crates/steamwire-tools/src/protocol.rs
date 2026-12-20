//! Moving steamwire's protocol definitions (`proto/` and `steamd/`) to a newer
//! upstream, and what changes in them: messages, enums, services and their
//! fields and values, which is what changes in the generated public API.
//!
//! The upstream is a SteamKit2 checkout at the commit to move to:
//! `Resources/SteamLanguage` for `steamd/`, and the `Resources/Protobufs`
//! submodule (SteamTracking/Protobufs) for each proto set. Only the files
//! steamwire already has are taken: upstream files that are new are listed,
//! for a decision.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The declarations of a file: each block (`message A.B`, `enum E`,
/// `service S`, `class MsgX<...>`) and its entries (fields by number, enum
/// values and steamd entries by name, methods by name), each with its
/// normalized line.
pub type Outline = BTreeMap<String, BTreeMap<String, String>>;

fn without_comment(line: &str) -> &str {
    line.split("//").next().unwrap_or_default().trim()
}

fn normalize(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The outline of a `.proto` file.
pub fn outline_proto(text: &str) -> Outline {
    let mut outline = Outline::new();
    // the open blocks: (kind and qualified name, or None for an oneof or other block)
    let mut stack: Vec<Option<String>> = Vec::new();
    let current = |stack: &[Option<String>]| stack.iter().rev().find_map(|b| b.clone());
    for raw in text.lines() {
        let line = without_comment(raw);
        if line.is_empty() {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if line.ends_with('{') {
            let block = match words.as_slice() {
                [kind @ ("message" | "enum" | "service"), name, ..] => {
                    let name = name.trim_end_matches('{');
                    let parent = stack
                        .iter()
                        .rev()
                        .find_map(|b| b.as_ref())
                        .map(|p| p.split_once(' ').map_or(p.as_str(), |(_, n)| n).to_string());
                    let name = parent.map_or(name.to_string(), |p| format!("{p}.{name}"));
                    let key = format!("{kind} {name}");
                    outline.entry(key.clone()).or_default();
                    Some(key)
                }
                _ => None,
            };
            stack.push(block);
            continue;
        }
        if line.starts_with('}') {
            stack.pop();
            continue;
        }
        let Some(block) = current(&stack) else { continue };
        if !line.ends_with(';') {
            continue;
        }
        let key = if block.starts_with("enum ") {
            words.first().map(|w| w.trim_end_matches(';').to_string())
        } else if block.starts_with("service ") {
            words.get(1).map(|w| w.split('(').next().unwrap_or(w).to_string())
        } else {
            // a field: its number
            line.split_once('=')
                .map(|(_, n)| n.trim().split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default().to_string())
        };
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            outline.entry(block).or_default().insert(key, normalize(line));
        }
    }
    outline
}

/// The outline of a `.steamd` file.
pub fn outline_steamd(text: &str) -> Outline {
    let mut outline = Outline::new();
    let (mut header, mut block): (Option<String>, Option<String>) = (None, None);
    for raw in text.lines() {
        let line = without_comment(raw);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('{') {
            block = header.take();
            if let Some(block) = &block {
                outline.entry(block.clone()).or_default();
            }
            continue;
        }
        if line.starts_with('}') {
            block = None;
            continue;
        }
        match &block {
            None => header = Some(normalize(line)),
            Some(block) => {
                let Some((declaration, _)) = line.split_once(';') else { continue };
                let name_part = declaration.split_once('=').map_or(declaration, |(l, _)| l);
                if let Some(key) = name_part.split_whitespace().last() {
                    outline.entry(block.clone()).or_default().insert(key.to_string(), normalize(line));
                }
            }
        }
    }
    outline
}

/// `new_text` (an upstream `.steamd` file) with each enum member that
/// `old_text` had and upstream dropped or renamed put back, at the end of its
/// enum, as `obsolete` (so `#[deprecated]` instead of gone from the public
/// API), and those members as `Enum::Member`.
pub fn keep_dropped_members(old_text: &str, new_text: &str) -> (String, Vec<String>) {
    let (old, new) = (outline_steamd(old_text), outline_steamd(new_text));
    let newline = if new_text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(new_text.len());
    let mut kept = Vec::new();
    let (mut header, mut block): (Option<String>, Option<String>) = (None, None);
    for raw in new_text.split_inclusive('\n') {
        let line = without_comment(raw);
        if line.starts_with('{') {
            block = header.take();
        } else if line.starts_with('}') {
            let enum_name = block.take().filter(|b| b.starts_with("enum ") || b.starts_with("public enum "));
            if let Some(name) = enum_name {
                let (before, after) = (old.get(&name), new.get(&name));
                for (member, declaration) in before.into_iter().flatten() {
                    if after.is_some_and(|a| a.contains_key(member)) {
                        continue;
                    }
                    let obsolete = if declaration.contains("obsolete") { "" } else { " obsolete" };
                    out.push_str(&format!("\t{declaration}{obsolete}{newline}"));
                    let enum_name = name.split_whitespace().find(|w| *w != "public" && *w != "enum").unwrap_or(&name);
                    let enum_name = enum_name.split('<').next().unwrap_or(enum_name);
                    kept.push(format!("{enum_name}::{member}"));
                }
            }
        } else if block.is_none() && !line.is_empty() && !line.starts_with('#') {
            header = Some(normalize(line));
        }
        out.push_str(raw);
    }
    (out, kept)
}

/// The differences between two outlines, one line each: `+` added, `-`
/// removed, `~` changed.
pub fn diff_outlines(old: &Outline, new: &Outline) -> Vec<String> {
    let mut lines = Vec::new();
    for (block, entries) in new {
        match old.get(block) {
            None => lines.push(format!("+ {block} ({} entries)", entries.len())),
            Some(before) => {
                for (key, line) in entries {
                    match before.get(key) {
                        None => lines.push(format!("+ {block}: {line}")),
                        Some(was) if was != line => lines.push(format!("~ {block}: {was} -> {line}")),
                        Some(_) => {}
                    }
                }
                for (key, line) in before {
                    if !entries.contains_key(key) {
                        lines.push(format!("- {block}: {line}"));
                    }
                }
            }
        }
    }
    for block in old.keys().filter(|b| !new.contains_key(*b)) {
        lines.push(format!("- {block}"));
    }
    lines
}

/// One directory of steamwire's and where it comes from upstream.
#[derive(Clone, Debug)]
pub struct Source {
    /// The upstream directory.
    pub upstream: PathBuf,
    /// steamwire's directory.
    pub local: PathBuf,
    /// The files' extension: `proto` or `steamd`.
    pub extension: &'static str,
}

/// The directories of a SteamKit2 checkout that steamwire's `crate_dir`
/// (`crates/steamwire`) takes its definitions from.
pub fn sources(steamkit: &Path, crate_dir: &Path) -> Vec<Source> {
    let mut sources = vec![Source {
        upstream: steamkit.join("Resources/SteamLanguage"),
        local: crate_dir.join("steamd"),
        extension: "steamd",
    }];
    for set in ["steam", "csgo", "dota2", "tf2", "deadlock", "webui"] {
        sources.push(Source {
            upstream: steamkit.join("Resources/Protobufs").join(set),
            local: crate_dir.join("proto").join(set),
            extension: "proto",
        });
    }
    sources
}

/// A file that differs upstream.
#[derive(Clone, Debug)]
pub struct Changed {
    /// The upstream file.
    pub upstream: PathBuf,
    /// steamwire's file.
    pub local: PathBuf,
    /// What changed in its declarations ([`diff_outlines`]); empty if only
    /// comments or formatting did.
    pub changes: Vec<String>,
}

/// What moving to the upstream would change.
#[derive(Clone, Debug, Default)]
pub struct Update {
    /// Files that differ.
    pub changed: Vec<Changed>,
    /// Files that are the same.
    pub unchanged: usize,
    /// steamwire's files that upstream no longer has (kept).
    pub gone_upstream: Vec<PathBuf>,
    /// Upstream files steamwire doesn't have (not taken).
    pub new_upstream: Vec<PathBuf>,
}

fn files(dir: &Path, extension: &str) -> std::io::Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == extension) {
            let name = path.file_name().expect("a file").to_string_lossy().into_owned();
            files.insert(name, path);
        }
    }
    Ok(files)
}

/// Compares steamwire's definitions with the upstream's.
pub fn compare(sources: &[Source]) -> Result<Update, String> {
    let mut update = Update::default();
    for source in sources {
        let read = |dir: &Path| files(dir, source.extension).map_err(|e| format!("{}: {e}", dir.display()));
        let (local, upstream) = (read(&source.local)?, read(&source.upstream)?);
        for (name, local_path) in &local {
            let Some(upstream_path) = upstream.get(name) else {
                update.gone_upstream.push(local_path.clone());
                continue;
            };
            // line endings aside: a checkout on Windows may have CRLF where the other has LF
            let text = |path: &Path| {
                std::fs::read_to_string(path)
                    .map(|t| t.replace("\r\n", "\n"))
                    .map_err(|e| format!("{}: {e}", path.display()))
            };
            let (before, after) = (text(local_path)?, text(upstream_path)?);
            if before == after {
                update.unchanged += 1;
                continue;
            }
            let outline = if source.extension == "steamd" { outline_steamd } else { outline_proto };
            update.changed.push(Changed {
                upstream: upstream_path.clone(),
                local: local_path.clone(),
                changes: diff_outlines(&outline(&before), &outline(&after)),
            });
        }
        update.new_upstream.extend(upstream.iter().filter(|(n, _)| !local.contains_key(*n)).map(|(_, p)| p.clone()));
    }
    Ok(update)
}

/// Copies the changed files over steamwire's. In `.steamd` files the enum
/// members upstream dropped are kept as `obsolete` ([`keep_dropped_members`]);
/// returns them.
pub fn apply(update: &Update) -> Result<Vec<String>, String> {
    let mut kept = Vec::new();
    for changed in &update.changed {
        let failed = |e: std::io::Error| format!("{} -> {}: {e}", changed.upstream.display(), changed.local.display());
        if changed.local.extension().is_some_and(|e| e == "steamd") {
            let old = std::fs::read_to_string(&changed.local).map_err(failed)?;
            let new = std::fs::read_to_string(&changed.upstream).map_err(failed)?;
            let (merged, names) = keep_dropped_members(&old, &new);
            std::fs::write(&changed.local, merged).map_err(failed)?;
            kept.extend(names);
        } else {
            std::fs::copy(&changed.upstream, &changed.local).map_err(failed)?;
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proto_outlines_and_diffs() {
        let old = outline_proto(
            "message A {\n\toptional uint32 x = 1; // a comment\n\tmessage B {\n\t\toptional string s = 1;\n\t}\n\
             \toneof o {\n\t\tint32 y = 2;\n\t}\n}\nenum E {\n\tE_A = 0;\n\tE_B = 1;\n}\n\
             service S {\n\trpc Get (.A) returns (.A);\n}\nmessage Gone {\n}\n",
        );
        assert_eq!(old["message A"]["2"], "int32 y = 2;");
        assert_eq!(old["message A.B"]["1"], "optional string s = 1;");
        assert_eq!(old["service S"]["Get"], "rpc Get (.A) returns (.A);");
        let new = outline_proto(
            "message A {\n  optional uint64 x = 1;\n  message B {\n    optional string s = 1;\n    optional bool t = 2;\n  }\n}\n\
             enum E {\n\tE_A = 0;\n}\nservice S {\n\trpc Get (.A) returns (.A);\n\trpc Put (.A) returns (.A);\n}\nmessage New {\n}\n",
        );
        assert_eq!(
            diff_outlines(&old, &new),
            [
                "- enum E: E_B = 1;",
                "~ message A: optional uint32 x = 1; -> optional uint64 x = 1;",
                "- message A: int32 y = 2;",
                "+ message A.B: optional bool t = 2;",
                "+ message New (0 entries)",
                "+ service S: rpc Put (.A) returns (.A);",
                "- message Gone",
            ]
        );
    }

    #[test]
    fn steamd_outlines() {
        let text = "#import \"header.steamd\"\nenum EMsg\n{\n\tInvalid = 0;\n\tRemoteSysID = 128; removed\n};\n\
                    class MsgX<EMsg::X>\n{\n\tconst uint V = 1;\n\tuint protocolVersion = MsgX::V;\n};\n";
        let outline = outline_steamd(text);
        assert_eq!(outline["enum EMsg"]["RemoteSysID"], "RemoteSysID = 128; removed");
        assert_eq!(outline["class MsgX<EMsg::X>"]["protocolVersion"], "uint protocolVersion = MsgX::V;");
        let newer = outline_steamd(&text.replace("Invalid = 0;", "Invalid = 0;\n\tClientLogon = 5514;"));
        assert_eq!(diff_outlines(&outline, &newer), ["+ enum EMsg: ClientLogon = 5514;"]);
    }

    #[test]
    fn compares_and_applies_directories() {
        let root = std::env::temp_dir().join(format!("steamwire-protocol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (upstream, local) = (root.join("upstream"), root.join("local"));
        for dir in [&upstream, &local] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(local.join("a.proto"), "message A {\n\toptional int32 x = 1;\n}\n").unwrap();
        std::fs::write(local.join("same.proto"), "message S {\n}\n").unwrap();
        std::fs::write(local.join("old.proto"), "").unwrap();
        std::fs::write(upstream.join("a.proto"), "message A {\n\toptional int32 x = 1;\n\toptional int32 y = 2;\n}\n")
            .unwrap();
        // CRLF where steamwire's has LF: the same file
        std::fs::write(upstream.join("same.proto"), "message S {\r\n}\r\n").unwrap();
        std::fs::write(upstream.join("new.proto"), "").unwrap();
        let sources = [Source { upstream: upstream.clone(), local: local.clone(), extension: "proto" }];
        let update = compare(&sources).unwrap();
        assert_eq!(update.unchanged, 1);
        assert_eq!(update.changed.len(), 1);
        assert_eq!(update.changed[0].changes, ["+ message A: optional int32 y = 2;"]);
        assert_eq!(update.gone_upstream, [local.join("old.proto")]);
        assert_eq!(update.new_upstream, [upstream.join("new.proto")]);
        apply(&update).unwrap();
        assert!(compare(&sources).unwrap().changed.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn members_dropped_upstream_are_kept_as_obsolete() {
        let old = "enum EOSType<int>\r\n{\r\n\tUnknown = -1;\r\n\tWin11 = 20;\r\n\tGone = 3; obsolete\r\n};\r\n\
                   class MsgA\r\n{\r\n\tuint x;\r\n};\r\n";
        let new = "enum EOSType<int>\r\n{\r\n\tOSUnknown = -1;\r\n\tWin11 = 21;\r\n};\r\nclass MsgA\r\n{\r\n};\r\n";
        let (merged, kept) = keep_dropped_members(old, new);
        // renamed and dropped members come back, deprecated; a changed value and class fields don't
        assert_eq!(kept, ["EOSType::Gone", "EOSType::Unknown"]);
        assert_eq!(
            merged,
            "enum EOSType<int>\r\n{\r\n\tOSUnknown = -1;\r\n\tWin11 = 21;\r\n\tGone = 3; obsolete\r\n\
             \tUnknown = -1; obsolete\r\n};\r\nclass MsgA\r\n{\r\n};\r\n"
        );
        // a second run changes nothing
        assert_eq!(keep_dropped_members(&merged, &merged), (merged.clone(), vec![]));
    }
}
