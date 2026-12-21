use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Deserialize)]
pub struct AppHit {
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub developer_name: Option<String>,
    #[serde(default)]
    pub verification_verified: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct AppDetails {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub developer_name: String,
    pub icon: Option<String>,
    pub license: String,
    pub homepage: Option<String>,
    pub version: Option<String>,
    pub screenshots: Vec<String>,
}

#[derive(Deserialize)]
struct SearchResp {
    #[serde(default)]
    hits: Vec<AppHit>,
}

#[derive(Deserialize)]
struct AppsOfWeekResp {
    #[serde(default)]
    apps: Vec<AppOfWeekPick>,
}

#[derive(Deserialize)]
struct AppOfWeekPick {
    #[serde(default)]
    app_id: String,
}

#[derive(Deserialize)]
struct RawAppstream {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    developer_name: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    project_license: Option<String>,
    #[serde(default)]
    urls: Option<RawUrls>,
    #[serde(default)]
    releases: Vec<RawRelease>,
    #[serde(default)]
    screenshots: Vec<RawScreenshot>,
}

#[derive(Deserialize)]
struct RawUrls {
    homepage: Option<String>,
}

#[derive(Deserialize)]
struct RawRelease {
    version: Option<String>,
}

#[derive(Deserialize)]
struct RawScreenshot {
    #[serde(default)]
    sizes: Vec<RawShotSize>,
}

#[derive(Deserialize)]
struct RawShotSize {
    #[serde(default)]
    width: String,
    #[serde(default)]
    src: String,
}

pub fn is_flatpak_installed() -> bool {
    Path::new("/usr/bin/flatpak").exists()
        || Command::new("sh")
            .args(["-c", "command -v flatpak >/dev/null 2>&1"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
}

pub fn is_flathub_enabled() -> bool {
    if !is_flatpak_installed() {
        return false;
    }
    let out = Command::new("flatpak")
        .args(["remotes", "--columns=name"])
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .any(|l| l.trim() == "flathub"),
        _ => false,
    }
}

pub fn fetch_installed_ids() -> HashSet<String> {
    let mut set = HashSet::new();
    if !is_flatpak_installed() {
        return set;
    }
    if let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let id = line.trim();
                if !id.is_empty() {
                    set.insert(id.to_string());
                }
            }
        }
    }
    set
}

pub fn fetch_installed_apps() -> Vec<AppHit> {
    let mut list = Vec::new();
    if !is_flatpak_installed() {
        return list;
    }
    if let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application,name,description"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let cols: Vec<&str> = line.split('\t').collect();
                let app_id = cols.first().map(|s| s.trim()).unwrap_or("");
                if app_id.is_empty() {
                    continue;
                }
                let name = cols
                    .get(1)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(app_id)
                    .to_string();
                let summary = cols.get(2).map(|s| s.trim()).unwrap_or("").to_string();
                let icon = Some(format!(
                    "https://dl.flathub.org/media/icons/128x128/{app_id}.png"
                ));
                list.push(AppHit {
                    app_id: app_id.to_string(),
                    name,
                    summary,
                    icon,
                    developer_name: None,
                    verification_verified: None,
                });
            }
        }
    }
    list
}

fn curl_get(url: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "15", url])
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Network error: {}", err.trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8: {e}"))
}

fn curl_post_json(url: &str, body: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "-H",
            "Content-Type: application/json",
            "-d",
            body,
            url,
        ])
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Search error: {}", err.trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8: {e}"))
}

pub fn fetch_popular() -> Result<Vec<AppHit>, String> {
    let raw = curl_get("https://flathub.org/api/v2/collection/popular?page=1&per_page=30")?;
    let parsed: SearchResp =
        serde_json::from_str(&raw).map_err(|e| format!("JSON parse error: {e}"))?;
    Ok(parsed.hits)
}

pub fn fetch_app_of_the_week() -> Option<AppHit> {
    let today = Command::new("date")
        .arg("+%F")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(date_str) = today {
        let url = format!("https://flathub.org/api/v2/app-picks/apps-of-the-week/{date_str}");
        if let Ok(raw) = curl_get(&url) {
            if let Ok(parsed) = serde_json::from_str::<AppsOfWeekResp>(&raw) {
                if let Some(pick) = parsed.apps.into_iter().find(|p| !p.app_id.is_empty()) {
                    if let Ok(d) = fetch_app_details(&pick.app_id) {
                        return Some(AppHit {
                            app_id: d.id,
                            name: d.name,
                            summary: d.summary,
                            icon: d.icon,
                            developer_name: Some(d.developer_name),
                            verification_verified: Some(true),
                        });
                    }
                }
            }
        }
    }

    let raw = curl_get("https://flathub.org/api/v2/collection/trending?page=1&per_page=5").ok()?;
    let parsed: SearchResp = serde_json::from_str(&raw).ok()?;
    parsed.hits.into_iter().next()
}

pub fn fetch_category(category: &str) -> Result<Vec<AppHit>, String> {
    let url = format!(
        "https://flathub.org/api/v2/collection/category/{category}?page=1&per_page=30"
    );
    let raw = curl_get(&url)?;
    let parsed: SearchResp =
        serde_json::from_str(&raw).map_err(|e| format!("JSON parse error: {e}"))?;
    Ok(parsed.hits)
}

pub fn search_apps(query: &str) -> Result<Vec<AppHit>, String> {
    let body = serde_json::json!({ "query": query }).to_string();
    let raw = curl_post_json("https://flathub.org/api/v2/search", &body)?;
    let parsed: SearchResp =
        serde_json::from_str(&raw).map_err(|e| format!("JSON parse error: {e}"))?;
    Ok(parsed.hits)
}

pub fn fetch_app_details(app_id: &str) -> Result<AppDetails, String> {
    let url = format!("https://flathub.org/api/v2/appstream/{app_id}");
    let raw = curl_get(&url)?;
    let parsed: RawAppstream =
        serde_json::from_str(&raw).map_err(|e| format!("JSON parse error: {e}"))?;

    let mut screenshots = Vec::new();
    for shot in parsed.screenshots.iter().take(4) {
        let best = shot
            .sizes
            .iter()
            .find(|s| s.width == "752" || s.width == "624")
            .or_else(|| {
                shot.sizes
                    .iter()
                    .max_by_key(|s| s.width.parse::<u32>().unwrap_or(0))
            });
        if let Some(b) = best {
            if !b.src.is_empty() {
                screenshots.push(b.src.clone());
            }
        }
    }

    Ok(AppDetails {
        id: if parsed.id.is_empty() {
            app_id.to_string()
        } else {
            parsed.id
        },
        name: parsed.name,
        summary: parsed.summary,
        description: html_to_plain(parsed.description.as_deref().unwrap_or("")),
        developer_name: parsed
            .developer_name
            .unwrap_or_else(|| "Unknown developer".to_string()),
        icon: parsed.icon,
        license: parsed
            .project_license
            .unwrap_or_else(|| "Open Source".to_string()),
        homepage: parsed.urls.and_then(|u| u.homepage),
        version: parsed.releases.first().and_then(|r| r.version.clone()),
        screenshots,
    })
}

pub fn html_to_plain(html: &str) -> String {
    let normalized = html
        .replace("</p>", "\n\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<li>", "• ")
        .replace("</li>", "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_tag = false;
    for ch in normalized.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    decoded.trim().to_string()
}

pub fn cache_dir() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".cache")
        });
    let dir = base.join("slick-store");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn download_cached_image(url: &str, key: &str) -> Option<PathBuf> {
    let safe_key: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = cache_dir().join(format!("{safe_key}.png"));
    if path.exists() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
        return Some(path);
    }
    let tmp = cache_dir().join(format!("{safe_key}.part"));
    let ok = Command::new("curl")
        .args(["-fsSL", "--max-time", "12", url, "-o"])
        .arg(&tmp)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
        if fs::rename(&tmp, &path).is_ok() {
            return Some(path);
        }
    }
    let _ = fs::remove_file(&tmp);
    None
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for nc in chars.by_ref() {
                    if nc.is_ascii_alphabetic() || nc == '@' || nc == '~' {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn run_shell_streaming<F>(script: &str, mut on_line: F) -> Result<(), String>
where
    F: FnMut(String),
{
    let wrapped = format!("{script} 2>&1");
    let mut child = Command::new("/bin/sh")
        .args(["-c", &wrapped])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start command: {e}"))?;

    let mut last_err: Option<String> = None;
    let mut last_nonempty: Option<String> = None;

    if let Some(mut stdout) = child.stdout.take() {
        let mut buf = [0u8; 4096];
        let mut line_buf: Vec<u8> = Vec::new();
        let mut handle_line = |raw: &[u8]| {
            let clean = strip_ansi(&String::from_utf8_lossy(raw));
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                return;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("error:")
                || lower.starts_with("fatal:")
                || lower.contains("unable to ")
                || lower.contains("can't ")
                || lower.contains("no space")
                || lower.contains("permission denied")
                || lower.contains("not found")
                || lower.contains("failed")
            {
                let msg = trimmed
                    .strip_prefix("error:")
                    .or_else(|| trimmed.strip_prefix("Error:"))
                    .unwrap_or(trimmed)
                    .trim()
                    .to_string();
                last_err = Some(msg);
            }
            last_nonempty = Some(trimmed.to_string());
            on_line(trimmed.to_string());
        };

        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\n' || b == b'\r' {
                    if !line_buf.is_empty() {
                        handle_line(&line_buf);
                        line_buf.clear();
                    }
                } else {
                    line_buf.push(b);
                }
            }
        }
        if !line_buf.is_empty() {
            handle_line(&line_buf);
        }
    }

    let status = child.wait().map_err(|e| format!("Wait error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(last_err
            .or(last_nonempty)
            .unwrap_or_else(|| format!("Command exited with status {status}")))
    }
}
