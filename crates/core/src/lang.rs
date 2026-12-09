//! Code block languages (behavior-spec §8.3). The document model stores the
//! display name; DocxXML's `lang` attribute uses a lowercase token.

/// (display name, XML token, extra aliases), in menu order.
pub const LANGS: &[(&str, &str, &[&str])] = &[
    ("Plain Text", "plaintext", &["plain", "text", "txt"]),
    ("ABAP", "abap", &[]),
    ("Ada", "ada", &[]),
    ("Apache", "apache", &[]),
    ("Apex", "apex", &[]),
    ("Assembly language", "assembly", &["asm"]),
    ("Bash", "bash", &["ash", "csh", "sh", "tcsh", "zsh"]),
    ("C#", "csharp", &["cs"]),
    ("C++", "cpp", &["cc", "hh"]),
    ("C", "c", &["h"]),
    ("CMake", "cmake", &[]),
    ("COBOL", "cobol", &[]),
    ("CSS", "css", &[]),
    ("CoffeeScript", "coffeescript", &["coffee"]),
    ("D", "d", &[]),
    ("Dart", "dart", &[]),
    ("Delphi", "delphi", &["dfm", "dpr", "pas", "pascal"]),
    ("Diff", "diff", &["patch"]),
    ("Django", "django", &["jinja"]),
    ("Dockerfile", "dockerfile", &["docker"]),
    ("Erlang", "erlang", &["erl"]),
    ("Fortran", "fortran", &["f90", "f95"]),
    ("Gherkin", "gherkin", &[]),
    ("Go", "go", &["golang"]),
    ("GraphQL", "graphql", &[]),
    ("Groovy", "groovy", &[]),
    ("HTML", "html", &[]),
    ("HTMLBars", "htmlbars", &[]),
    ("HTTP", "http", &["https"]),
    ("Haskell", "haskell", &["hs"]),
    ("JSON", "json", &[]),
    ("Java", "java", &["jsp"]),
    ("JavaScript", "javascript", &["js", "jsx"]),
    ("Julia", "julia", &[]),
    ("Kotlin", "kotlin", &["kt"]),
    ("LaTeX", "latex", &["math", "tex"]),
    ("Lisp", "lisp", &[]),
    ("Lua", "lua", &[]),
    ("MATLAB", "matlab", &[]),
    ("Makefile", "makefile", &["mak", "mk", "make"]),
    ("Markdown", "markdown", &["md"]),
    ("Mermaid", "mermaid", &["mmd"]),
    ("Nginx", "nginx", &[]),
    ("Objective-C", "objectivec", &["oc", "objc", "mm"]),
    ("OpenGL Shading Language", "glsl", &[]),
    ("PHP", "php", &[]),
    ("Perl", "perl", &["pl", "pm"]),
    ("PowerShell", "powershell", &["ps", "ps1"]),
    ("Prolog", "prolog", &[]),
    ("Properties", "properties", &[]),
    ("ProtoBuf", "protobuf", &["proto"]),
    ("Python", "python", &["py"]),
    ("R", "r", &[]),
    ("Ruby", "ruby", &["rb"]),
    ("Rust", "rust", &["rs"]),
    ("SAS", "sas", &[]),
    ("SCSS", "scss", &[]),
    ("SQL", "sql", &[]),
    ("Scala", "scala", &[]),
    ("Scheme", "scheme", &[]),
    ("Shell", "shell", &[]),
    ("Solidity", "solidity", &["sol"]),
    ("Swift", "swift", &[]),
    ("TOML", "toml", &["ini"]),
    ("Thrift", "thrift", &[]),
    ("TypeScript", "typescript", &["ts", "tsx"]),
    ("VBScript", "vbscript", &["vbs"]),
    ("VHDL", "vhdl", &[]),
    ("Verilog", "verilog", &["v"]),
    ("Visual Basic", "vb", &["visualbasic"]),
    ("XML", "xml", &["svg"]),
    ("YAML", "yaml", &["yml"]),
];

pub const PLAIN: &str = "Plain Text";

/// Only known source formats, not fuzzy matches or generic text attachments.
pub fn from_filename(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        "dockerfile" | "containerfile" => "Dockerfile",
        "makefile" | "gnumakefile" => "Makefile",
        "cmakelists.txt" => "CMake",
        _ => match name.rsplit_once('.')?.1 {
            "rs" => "Rust", "py" | "pyw" => "Python", "java" => "Java",
            "js" | "jsx" | "mjs" | "cjs" => "JavaScript", "ts" | "tsx" | "mts" | "cts" => "TypeScript",
            "c" | "h" => "C", "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "C++", "cs" => "C#",
            "go" => "Go", "kt" | "kts" => "Kotlin", "swift" => "Swift", "dart" => "Dart",
            "rb" => "Ruby", "php" => "PHP", "lua" => "Lua", "sh" | "bash" | "zsh" => "Bash", "ps1" => "PowerShell",
            "sql" => "SQL", "json" => "JSON", "yaml" | "yml" => "YAML", "toml" => "TOML",
            "html" | "htm" => "HTML", "xml" => "XML", "css" => "CSS", "scss" => "SCSS",
            "diff" | "patch" => "Diff",
            _ => return None,
        },
    })
}

/// Conservative detection for pasted text with no filename or language tag.
pub fn guess_source(source: &str) -> Option<&'static str> {
    if source.len() > 1024 * 1024 { return None }
    let s = source.trim_start_matches('\u{feff}').trim();
    let line = |prefix: &str| s.lines().take(100).any(|l| l.trim_start().starts_with(prefix));
    let first = s.lines().next()?;
    if first.starts_with("#!") {
        if first.contains("python") { return Some("Python") }
        if first.split(|c: char| c.is_whitespace() || c == '/').any(|word| matches!(word, "sh" | "bash" | "zsh")) { return Some("Bash") }
    }
    if (s.starts_with('{') || s.starts_with('[')) && serde_json::from_str::<serde_json::Value>(s).is_ok() { return Some("JSON") }
    if s.starts_with("<?xml ") { return Some("XML") }
    if s.to_ascii_lowercase().starts_with("<!doctype html") || s.starts_with("<html>") { return Some("HTML") }
    if line("using System") { return Some("C#") }
    if line("import java.") || line("public class ") && s.contains("public static void main(") { return Some("Java") }
    if line("fn main(") || line("use std::") || line("pub fn ") { return Some("Rust") }
    if line("package main") && (line("func ") || line("import ")) { return Some("Go") }
    if line("#include <") { return Some(if s.contains("std::") || s.contains("<iostream>") { "C++" } else { "C" }) }
    if line("def ") && s.lines().any(|l| l.trim_start().starts_with("def ") && l.trim_end().ends_with("):")) { return Some("Python") }
    if s.starts_with("<?php") { return Some("PHP") }
    if line("interface ") && s.contains('{') || line("export type ") { return Some("TypeScript") }
    if s.contains("console.log(") || (line("const ") || line("let ")) && s.contains("=>") { return Some("JavaScript") }
    let upper = s.to_ascii_uppercase();
    if (upper.starts_with("SELECT ") && upper.split_whitespace().any(|w| w == "FROM"))
        || upper.starts_with("CREATE TABLE ") || upper.starts_with("INSERT INTO ") { return Some("SQL") }
    None
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').flat_map(char::to_lowercase).collect()
}

fn exact(s: &str) -> Option<&'static str> {
    let q = squash(s);
    LANGS
        .iter()
        .find(|(name, token, aliases)| squash(name) == q || *token == q || aliases.contains(&q.as_str()))
        .map(|(name, ..)| *name)
}

/// Display name for a DocxXML `lang` token. Unknown tokens are kept as-is
/// so they survive a round trip.
pub fn from_token(token: &str) -> String {
    if token.trim().is_empty() {
        return PLAIN.into();
    }
    exact(token).map_or_else(|| token.to_string(), str::to_string)
}

/// DocxXML `lang` token for a display name.
pub fn to_token(name: &str) -> String {
    LANGS.iter().find(|(n, ..)| *n == name).map_or_else(|| name.to_string(), |(_, t, _)| t.to_string())
}

/// Resolves a typed info string (``` fence, paste): exact alias, then display
/// name prefix, then fuzzy subsequence; Plain Text otherwise.
pub fn resolve(s: &str) -> &'static str {
    // A typed `shell` goes to Bash.
    if squash(s) == "shell" {
        return "Bash";
    }
    if let Some(n) = exact(s) {
        return n;
    }
    let q = squash(s);
    if q.is_empty() {
        return PLAIN;
    }
    if let Some((n, ..)) = LANGS.iter().find(|(n, ..)| squash(n).starts_with(&q)) {
        return n;
    }
    let subseq = |hay: &str| {
        let mut it = hay.chars();
        q.chars().all(|c| it.any(|h| h == c))
    };
    LANGS.iter().find(|(n, ..)| subseq(&squash(n))).map_or(PLAIN, |(n, ..)| n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip() {
        for (name, token, _) in LANGS {
            assert_eq!(from_token(token), *name);
            assert_eq!(to_token(name), *token);
        }
        assert_eq!(from_token("brainfuck"), "brainfuck");
        assert_eq!(to_token("brainfuck"), "brainfuck");
    }

    #[test]
    fn resolve_info_strings() {
        assert_eq!(resolve(""), PLAIN);
        assert_eq!(resolve("rs"), "Rust");
        assert_eq!(resolve("zsh"), "Bash");
        assert_eq!(resolve("shell"), "Bash");
        assert_eq!(resolve("C++"), "C++");
        assert_eq!(resolve("type"), "TypeScript");
        assert_eq!(resolve("objective-c"), "Objective-C");
        assert_eq!(resolve("qqqq"), PLAIN);
    }

    #[test]
    fn identifies_source_without_guessing_generic_attachments() {
        for (name, lang) in [("Main.JAVA", "Java"), ("server.ts", "TypeScript"), ("Dockerfile", "Dockerfile"), ("CMakeLists.txt", "CMake")] {
            assert_eq!(from_filename(name), Some(lang));
        }
        for name in ["notes.txt", "data.csv", "main.py.exe", "report.pdf"] { assert_eq!(from_filename(name), None); }
        assert_eq!(guess_source("def hello():\n    print('你好')"), Some("Python"));
        assert_eq!(guess_source("{\"ready\": true}"), Some("JSON"));
        assert_eq!(guess_source("普通文字\n第二行"), None);
        assert_eq!(guess_source("{not JSON}"), None);
    }
}
