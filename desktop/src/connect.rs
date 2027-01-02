//! Settings > AI agents: adds Ferrow's MCP server (`ferrow --mcp`) to the AI assistants on this
//! computer and shows which ones have it.
//!
//! Claude Code is asked through its own CLI. The others keep their servers in a config file: it is
//! parsed, only Ferrow's entry is set, everything else stays, and the old file is kept beside it as
//! `<name>.ferrow-backup`. A file that cannot be parsed is never written.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Assistants in the order of the buttons: (id, name).
pub const AGENTS: [(&str, &str); 11] = [
    ("code", "Claude Code"),
    ("desktop", "Claude Desktop"),
    ("codex", "Codex"),
    ("cursor", "Cursor"),
    ("vscode", "VS Code (Copilot)"),
    ("copilot", "Copilot CLI"),
    ("gemini", "Gemini CLI"),
    ("antigravity", "Antigravity"),
    ("windsurf", "Windsurf"),
    ("kiro", "Kiro"),
    ("opencode", "OpenCode"),
];

/// Name of the server list in an assistant's config file.
fn list_key(id: &str) -> &'static str {
    match id {
        "opencode" => "mcp",
        "vscode" => "servers",
        _ => "mcpServers",
    }
}

/// The command an assistant starts: server name, program, arguments.
#[derive(Debug, Clone)]
pub struct Server {
    pub name: String,
    pub cmd: String,
    pub args: Vec<String>,
}

/// Where the assistants keep their settings (tests use a temp folder).
#[derive(Debug, Clone)]
pub struct Places {
    home: PathBuf,
    /// `%APPDATA%` and `%LOCALAPPDATA%` on Windows.
    roaming: Option<PathBuf>,
    local: Option<PathBuf>,
    codex: Option<PathBuf>,
    xdg: Option<PathBuf>,
}

impl Places {
    pub fn here() -> Places {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Places {
            home: dirs::home_dir().unwrap_or_default(),
            roaming: var("APPDATA").filter(|_| cfg!(windows)),
            local: var("LOCALAPPDATA").filter(|_| cfg!(windows)),
            codex: var("CODEX_HOME"),
            xdg: var("XDG_CONFIG_HOME"),
        }
    }

    /// Config files of an assistant: (folder that shows it is installed, file).
    fn files(&self, id: &str) -> Vec<(PathBuf, PathBuf)> {
        let one = |dir: PathBuf, file: &str| vec![(dir.clone(), dir.join(file))];
        match id {
            "codex" => one(self.codex.clone().unwrap_or_else(|| self.home.join(".codex")), "config.toml"),
            "cursor" => one(self.home.join(".cursor"), "mcp.json"),
            // Antigravity has its folder inside Gemini's: that alone is no Gemini CLI.
            "gemini" => one(self.home.join(".gemini"), "settings.json").into_iter().filter(|(d, f)| f.is_file() || !d.join("config").is_dir()).collect(),
            "antigravity" => one(self.home.join(".gemini").join("config"), "mcp_config.json"),
            "windsurf" => one(self.home.join(".codeium").join("windsurf"), "mcp_config.json"),
            "copilot" => one(self.home.join(".copilot"), "mcp-config.json"),
            "kiro" => one(self.home.join(".kiro").join("settings"), "mcp.json"),
            "vscode" => {
                let base = if cfg!(target_os = "macos") { Some(self.home.join("Library/Application Support")) } else { self.roaming.clone() };
                base.map(|b| one(b.join("Code").join("User"), "mcp.json")).unwrap_or_default()
            }
            "opencode" => {
                let dir = self.xdg.clone().unwrap_or_else(|| self.home.join(".config")).join("opencode");
                let file = ["opencode.json", "opencode.jsonc", "config.json"].into_iter().find(|f| dir.join(f).is_file()).unwrap_or("opencode.json");
                one(dir, file)
            }
            "desktop" => {
                let file = "claude_desktop_config.json";
                if cfg!(target_os = "macos") {
                    return one(self.home.join("Library/Application Support/Claude"), file);
                }
                let mut v = self.roaming.as_ref().map(|r| one(r.join("Claude"), file)).unwrap_or_default();
                // Store version of Claude: its own copy of Roaming.
                for e in self.local.iter().filter_map(|l| std::fs::read_dir(l.join("Packages")).ok()).flatten().flatten() {
                    if e.file_name().to_string_lossy().starts_with("Claude_") {
                        v.extend(one(e.path().join("LocalCache").join("Roaming").join("Claude"), file));
                    }
                }
                v
            }
            _ => Vec::new(),
        }
    }

    /// Ferrow is in this assistant's list. `None` = the assistant is not on this computer.
    fn connected(&self, id: &str, server: &str) -> Option<bool> {
        if id == "code" {
            let f = self.home.join(".claude.json");
            return f.is_file().then(|| read_json(&f).is_ok_and(|v| v["mcpServers"][server].is_object()));
        }
        let files: Vec<_> = self.files(id).into_iter().filter(|(d, _)| d.is_dir()).collect();
        if files.is_empty() {
            return None;
        }
        Some(files.iter().any(|(_, f)| match id {
            "codex" => std::fs::read_to_string(f).ok().and_then(|s| s.parse::<toml_edit::DocumentMut>().ok()).is_some_and(|d| d.get("mcp_servers").and_then(|t| t.get(server)).is_some()),
            _ => read_json(f).is_ok_and(|v| v[list_key(id)][server].is_object()),
        }))
    }
}

/// For the settings page: `[{id, name, state}]`, state `on`, `off` or `none` (not on this computer).
pub fn states(p: &Places, server: &str) -> Value {
    AGENTS
        .iter()
        .map(|(id, name)| {
            let state = match p.connected(id, server) {
                Some(true) => "on",
                Some(false) => "off",
                None => "none",
            };
            json!({"id": id, "name": name, "state": state})
        })
        .collect()
}

/// An empty or missing file is an empty object; a file that is not a JSON object is an error.
fn read_json(f: &Path) -> Result<Value, String> {
    let s = match std::fs::read_to_string(f) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(e.to_string()),
    };
    let s = s.trim_start_matches('\u{feff}');
    if s.trim().is_empty() {
        return Ok(json!({}));
    }
    let v: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
    if v.is_object() { Ok(v) } else { Err("it is not a list of settings".into()) }
}

/// The config text with Ferrow's entry set.
fn merged(id: &str, f: &Path, s: &Server) -> Result<String, String> {
    if id == "codex" {
        let old = match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.to_string()),
        };
        let mut doc = old.parse::<toml_edit::DocumentMut>().map_err(|e| e.message().to_string())?;
        let servers = doc.entry("mcp_servers").or_insert_with(|| {
            let mut t = toml_edit::Table::new();
            t.set_implicit(true); // no empty [mcp_servers] line
            toml_edit::Item::Table(t)
        });
        let servers = servers.as_table_like_mut().ok_or("mcp_servers is not a table")?;
        // Own settings in Ferrow's entry (timeouts, enabled) stay.
        if servers.get(&s.name).is_none_or(|e| !e.is_table_like()) {
            servers.insert(&s.name, toml_edit::table());
        }
        let e = servers.get_mut(&s.name).and_then(|e| e.as_table_like_mut()).ok_or("the entry is not a table")?;
        e.insert("command", toml_edit::value(s.cmd.clone()));
        e.insert("args", toml_edit::value(s.args.iter().cloned().collect::<toml_edit::Array>()));
        return Ok(doc.to_string());
    }
    let mut v = read_json(f)?;
    let key = list_key(id);
    if v[key].is_null() {
        v[key] = json!({});
    }
    let servers = v[key].as_object_mut().ok_or(format!("{key} is not a list"))?;
    let e = servers.entry(s.name.clone()).or_insert_with(|| json!({}));
    if !e.is_object() {
        *e = json!({});
    }
    if id == "opencode" {
        let mut cmd = vec![s.cmd.clone()];
        cmd.extend(s.args.iter().cloned());
        e["type"] = "local".into();
        e["command"] = cmd.into();
        e["enabled"] = true.into();
    } else {
        match id {
            "vscode" => e["type"] = "stdio".into(),
            "copilot" => {
                e["type"] = "local".into();
                if e["tools"].is_null() {
                    e["tools"] = json!(["*"]);
                }
            }
            _ => {}
        }
        e["command"] = s.cmd.clone().into();
        e["args"] = s.args.clone().into();
    }
    Ok(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n")
}

/// Writes `text` in one step, with a copy of the old file beside it. A link stays a link.
fn replace(f: &Path, text: &str) -> Result<(), String> {
    let f = std::fs::canonicalize(f).unwrap_or_else(|_| f.to_path_buf());
    let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if f.is_file() {
        std::fs::copy(&f, f.with_file_name(format!("{name}.ferrow-backup"))).map_err(|e| format!("no backup: {e}"))?;
    }
    let tmp = f.with_file_name(format!("{name}.ferrow-{}.tmp", std::process::id()));
    let r = (|| {
        std::fs::write(&tmp, text)?;
        // These files can hold keys: same access as before.
        if let Ok(m) = std::fs::metadata(&f) {
            std::fs::set_permissions(&tmp, m.permissions())?;
        }
        std::fs::rename(&tmp, &f)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.map_err(|e| e.to_string())
}

/// Adds Ferrow to an assistant with a config file. Returns a status line. `existing_only`: do not
/// create files (Microsoft Store: new files under AppData would land in Ferrow's private copy).
fn add_to_file(p: &Places, id: &str, name: &str, s: &Server, existing_only: bool) -> String {
    let by_hand = "Use \"Copy config\" and add it by hand.";
    let files: Vec<_> = p.files(id).into_iter().filter(|(d, _)| d.is_dir()).collect();
    if files.is_empty() {
        return format!("{name} was not found on this computer.");
    }
    let files: Vec<_> = files.into_iter().filter(|(_, f)| !existing_only || f.is_file()).collect();
    if files.is_empty() {
        return format!("{name} has no config file yet. {by_hand}");
    }
    let mut last = String::new();
    let mut changed = false;
    for (_, f) in &files {
        let r = merged(id, f, s).and_then(|text| {
            if std::fs::read_to_string(f).is_ok_and(|old| old == text) {
                return Ok(());
            }
            changed = true;
            replace(f, &text)
        });
        if let Err(e) = r {
            return format!("Nothing was changed: {} could not be read or written ({e}). {by_hand}", f.display());
        }
        last = f.display().to_string();
    }
    if changed { format!("Added to {name} ({last}). Restart {name} to use it.") } else { format!("{name} already has Ferrow.") }
}

/// Adds Ferrow to an assistant (one click in Settings). Returns a status line.
pub fn connect(id: &str, s: &Server) -> String {
    if cfg!(feature = "mas") {
        // The sandboxed App Store build leaves the files of other apps alone.
        return "Use Copy config and add the entry to your assistant yourself.".into();
    }
    if id == "code" {
        return claude_code(s);
    }
    match AGENTS.iter().find(|a| a.0 == id) {
        Some((_, name)) => add_to_file(&Places::here(), id, name, s, crate::update::store_package()),
        None => "Unknown assistant.".into(),
    }
}

/// Adds Ferrow to every assistant on this computer that does not have it. One line per assistant.
pub fn connect_all(s: &Server) -> String {
    let places = Places::here();
    let lines: Vec<String> = AGENTS.iter().filter(|(id, _)| places.connected(id, &s.name) == Some(false)).map(|(id, _)| connect(id, s)).collect();
    if !lines.is_empty() {
        return lines.join("\n");
    }
    let have: Vec<&str> = AGENTS.iter().filter(|(id, _)| places.connected(id, &s.name) == Some(true)).map(|a| a.1).collect();
    if have.is_empty() { "No AI assistant was found on this computer. Use \"Copy config\" for others.".into() } else { format!("Already connected: {}.", have.join(", ")) }
}

/// One line for the terminal. Windows shells do not wait for a window program and may have closed the
/// output already; `println!` would panic then, in the middle of the work.
fn say(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// `ferrow --connect [id | all | list]`: the same from a terminal, so an assistant can do it itself. Returns the exit code.
pub fn command(what: &str, s: &Server) -> i32 {
    match what {
        "list" => {
            for a in states(&Places::here(), &s.name).as_array().into_iter().flatten() {
                let note = match a["state"].as_str() {
                    Some("on") => "connected",
                    Some("off") => "not connected",
                    _ => "not found",
                };
                say(&format!("{:<12} {:<18} {note}", a["id"].as_str().unwrap_or(""), a["name"].as_str().unwrap_or("")));
            }
            0
        }
        "all" => {
            say(&connect_all(s));
            0
        }
        id if AGENTS.iter().any(|a| a.0 == id) => {
            say(&connect(id, s));
            i32::from(Places::here().connected(id, &s.name) != Some(true))
        }
        _ => {
            let ids: Vec<&str> = AGENTS.iter().map(|a| a.0).collect();
            say(&format!("ferrow --connect all | list | {}", ids.join(" | ")));
            2
        }
    }
}

/// Claude Code (user scope) through its own CLI.
fn claude_code(s: &Server) -> String {
    let mut add = vec!["mcp".to_string(), "add".into(), "--scope".into(), "user".into(), s.name.clone(), "--".into(), s.cmd.clone()];
    add.extend(s.args.iter().cloned());
    let run = |a: &[String]| -> Result<std::process::Output, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg("claude").args(a).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            c.output().map_err(|e| e.to_string())
        }
        #[cfg(not(windows))]
        {
            // A login shell, so the PATH from the user's profile finds `claude` (and node for npm installs).
            let quoted: Vec<String> = a.iter().map(|s| format!("'{}'", s.replace('\'', r"'\''"))).collect();
            std::process::Command::new("/bin/zsh").arg("-lc").arg(format!("claude {}", quoted.join(" "))).output().map_err(|e| e.to_string())
        }
    };
    let _ = run(&["mcp".into(), "remove".into(), "--scope".into(), "user".into(), s.name.clone()]);
    match run(&add) {
        Ok(o) if o.status.success() => "Added to Claude Code. Start a new Claude Code session to use it.".into(),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            if err.contains("not found") || err.contains("not recognized") {
                "Claude Code was not found. Install it, or use \"Copy config\" and add it by hand.".into()
            } else {
                format!("Claude Code said: {}", err.lines().next().unwrap_or("error"))
            }
        }
        Err(e) => format!("Could not run Claude Code: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home folder in the temp folder; never the real one.
    fn places(name: &str) -> Places {
        let home = std::env::temp_dir().join(format!("ferrow-connect-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        Places { roaming: Some(home.join("Roaming")), local: None, codex: None, xdg: None, home }
    }

    fn server() -> Server {
        Server { name: "ferrow".into(), cmd: "/Applications/Ferrow.app/Contents/MacOS/ferrow".into(), args: vec!["--mcp".into()] }
    }

    fn add(p: &Places, id: &str) -> String {
        add_to_file(p, id, "X", &server(), false)
    }

    fn put(f: &Path, text: &str) {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    #[test]
    fn json_files_keep_everything_else() {
        for (id, file) in [("cursor", ".cursor/mcp.json"), ("gemini", ".gemini/settings.json")] {
            let p = places(id);
            let f = p.home.join(file);
            assert!(add(&p, id).contains("not found"), "no folder = not installed");
            assert_eq!(p.connected(id, "ferrow"), None);
            let old = r#"{"theme": "dark", "mcpServers": {"zeta": {"command": "z", "env": {"K": "v"}}, "alpha": {"url": "https://a"}}, "a": 1}"#;
            put(&f, old);
            assert_eq!(p.connected(id, "ferrow"), Some(false));
            assert!(add(&p, id).starts_with("Added"));
            let text = std::fs::read_to_string(&f).unwrap();
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["mcpServers"]["zeta"]["env"]["K"], "v");
            assert_eq!(v["mcpServers"]["alpha"]["url"], "https://a");
            assert_eq!(v["mcpServers"]["ferrow"], json!({"command": server().cmd, "args": ["--mcp"]}));
            assert!(text.find("theme") < text.find("mcpServers") && text.find("zeta") < text.find("alpha"), "order kept");
            assert_eq!(std::fs::read_to_string(f.with_file_name(format!("{}.ferrow-backup", f.file_name().unwrap().to_string_lossy()))).unwrap(), old);
            assert_eq!(p.connected(id, "ferrow"), Some(true));
            assert!(add(&p, id).contains("already"));
            let _ = std::fs::remove_dir_all(&p.home);
        }
    }

    #[test]
    fn each_assistant_gets_its_own_form() {
        let p = places("forms");
        let roaming = p.roaming.clone().unwrap();
        let code = if cfg!(target_os = "macos") { p.home.join("Library/Application Support/Code/User") } else { roaming.join("Code/User") };
        for d in [code.clone(), p.home.join(".copilot"), p.home.join(".gemini/config"), p.home.join(".codeium/windsurf"), p.home.join(".kiro/settings")] {
            std::fs::create_dir_all(d).unwrap();
        }
        assert_eq!(p.connected("gemini", "ferrow"), None, "only Antigravity is here");
        std::fs::write(p.home.join(".gemini/config/mcp_config.json"), "").unwrap(); // Antigravity's own first file
        for (id, file, want) in [
            ("vscode", code.join("mcp.json"), json!({"servers": {"ferrow": {"type": "stdio", "command": server().cmd, "args": ["--mcp"]}}})),
            ("copilot", p.home.join(".copilot/mcp-config.json"), json!({"mcpServers": {"ferrow": {"type": "local", "tools": ["*"], "command": server().cmd, "args": ["--mcp"]}}})),
            ("antigravity", p.home.join(".gemini/config/mcp_config.json"), json!({"mcpServers": {"ferrow": {"command": server().cmd, "args": ["--mcp"]}}})),
            ("windsurf", p.home.join(".codeium/windsurf/mcp_config.json"), json!({"mcpServers": {"ferrow": {"command": server().cmd, "args": ["--mcp"]}}})),
            ("kiro", p.home.join(".kiro/settings/mcp.json"), json!({"mcpServers": {"ferrow": {"command": server().cmd, "args": ["--mcp"]}}})),
        ] {
            assert_eq!(p.connected(id, "ferrow"), Some(false), "{id}");
            assert!(add(&p, id).starts_with("Added"), "{id}");
            assert_eq!(read_json(&file).unwrap(), want, "{id}");
            assert_eq!(p.connected(id, "ferrow"), Some(true), "{id}");
        }
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn missing_file_is_created() {
        let p = places("new");
        std::fs::create_dir_all(p.home.join(".cursor")).unwrap();
        assert!(add_to_file(&p, "cursor", "X", &server(), true).contains("no config file"), "store package creates nothing");
        assert!(!p.home.join(".cursor/mcp.json").exists());
        assert!(add(&p, "cursor").starts_with("Added"));
        assert_eq!(p.connected("cursor", "ferrow"), Some(true));
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn broken_files_are_not_touched() {
        let p = places("broken");
        for (id, file, text) in [
            ("cursor", ".cursor/mcp.json", "{\"mcpServers\": {"),
            ("gemini", ".gemini/settings.json", "// comment\n{\"theme\": 1}"),
            ("gemini", ".gemini/settings.json", "[1]"),
            ("cursor", ".cursor/mcp.json", "{\"mcpServers\": []}"),
            ("codex", ".codex/config.toml", "model = \n[x"),
            ("codex", ".codex/config.toml", "mcp_servers = 1\n"),
        ] {
            let f = p.home.join(file);
            put(&f, text);
            assert!(add(&p, id).starts_with("Nothing was changed"), "{text}");
            assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
        }
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn codex_toml_keeps_comments_and_tables() {
        let p = places("codex");
        let f = p.home.join(".codex/config.toml");
        let old = "# my settings\nmodel = \"o5\" # fast\n\n[mcp_servers.docs]\ncommand = \"docs\"\nargs = [\"-x\"]\n\n[tui]\ntheme = \"a\"\n";
        put(&f, old);
        assert!(add(&p, "codex").starts_with("Added"));
        let text = std::fs::read_to_string(&f).unwrap();
        for part in ["# my settings\nmodel = \"o5\" # fast", "[mcp_servers.docs]\ncommand = \"docs\"", "[tui]\ntheme = \"a\"", "[mcp_servers.ferrow]\ncommand = \"/Applications/Ferrow.app/Contents/MacOS/ferrow\"\nargs = [\"--mcp\"]"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert!(!text.contains("[mcp_servers]\n"));
        assert_eq!(p.connected("codex", "ferrow"), Some(true));
        // The user's own lines in Ferrow's entry stay when the program moved.
        put(&f, "[mcp_servers.ferrow]\ncommand = \"old\"\nstartup_timeout_sec = 40\n");
        assert!(add(&p, "codex").starts_with("Added"));
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("startup_timeout_sec = 40") && !text.contains("old"));
        assert!(add(&p, "codex").contains("already"));
        // Inline table form.
        put(&f, "mcp_servers = { docs = { command = \"d\" } }\n");
        assert!(add(&p, "codex").starts_with("Added"));
        let d: toml_edit::DocumentMut = std::fs::read_to_string(&f).unwrap().parse().unwrap();
        assert_eq!(d["mcp_servers"]["docs"]["command"].as_str(), Some("d"));
        assert_eq!(d["mcp_servers"]["ferrow"]["args"][0].as_str(), Some("--mcp"));
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn opencode_has_its_own_form() {
        let p = places("opencode");
        let f = p.home.join(".config/opencode/opencode.json");
        put(&f, r#"{"$schema": "https://opencode.ai/config.json", "provider": {"x": {}}}"#);
        assert!(add(&p, "opencode").starts_with("Added"));
        let v = read_json(&f).unwrap();
        assert_eq!(v["mcp"]["ferrow"], json!({"type": "local", "command": [server().cmd, "--mcp"], "enabled": true}));
        assert!(v["provider"]["x"].is_object());
        assert_eq!(p.connected("opencode", "ferrow"), Some(true));
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[cfg(unix)]
    #[test]
    fn links_and_access_rights_stay() {
        use std::os::unix::fs::PermissionsExt;
        let p = places("link");
        let real = p.home.join("dotfiles/mcp.json");
        put(&real, "{}");
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::create_dir_all(p.home.join(".cursor")).unwrap();
        let f = p.home.join(".cursor/mcp.json");
        std::os::unix::fs::symlink(&real, &f).unwrap();
        assert!(add(&p, "cursor").starts_with("Added"));
        assert!(std::fs::symlink_metadata(&f).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(p.connected("cursor", "ferrow"), Some(true));
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn states_for_the_settings_page() {
        let p = places("states");
        put(&p.home.join(".claude.json"), r#"{"mcpServers": {"ferrow": {"command": "x"}}}"#);
        std::fs::create_dir_all(p.home.join(".gemini")).unwrap();
        let s = states(&p, "ferrow");
        let of = |id: &str| s.as_array().unwrap().iter().find(|a| a["id"] == id).unwrap()["state"].as_str().unwrap().to_string();
        assert_eq!((of("code"), of("gemini"), of("codex")), ("on".into(), "off".into(), "none".into()));
        let _ = std::fs::remove_dir_all(&p.home);
    }
}
