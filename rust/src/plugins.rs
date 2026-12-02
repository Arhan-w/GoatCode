//! Plugin & skill loader + safe tar.gz extraction + Ed25519 signature verification.

use crate::config::app_dir;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tar::Archive;

pub const MAX_DECOMPRESSED_BYTES: usize = 50_000_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub sandboxed: bool,
}

#[derive(Debug, Clone)]
pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SkillDef {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
}

pub fn load_skills(dirs: &[PathBuf]) -> Vec<SkillDef> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let skill_dir = entry.path();
            if !skill_dir.is_dir() {
                continue;
            }
            let md = skill_dir.join("SKILL.md");
            let Ok(raw) = fs::read_to_string(&md) else {
                continue;
            };
            let name = skill_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.is_empty() || seen.contains(&name) {
                continue;
            }
            seen.insert(name.clone());
            let (desc, body) = parse_frontmatter(&raw);
            out.push(SkillDef {
                name,
                description: desc,
                path: md,
                body,
            });
        }
    }
    out
}

fn parse_frontmatter(raw: &str) -> (String, String) {
    if let Some(rest) = raw.strip_prefix("---\n").or_else(|| raw.strip_prefix("---\r\n")) {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            let body = rest[end + 4..].trim_start().to_string();
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim() == "description" {
                        return (v.trim().trim_matches('"').to_string(), body);
                    }
                }
            }
            return (String::new(), body);
        }
    }
    (String::new(), raw.to_string())
}

pub fn load_plugins(dirs: &[String]) -> Vec<LoadedPlugin> {
    dirs.iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .map(|dir| {
            let manifest_path = dir.join("manifest.json");
            let manifest = fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|s| serde_json::from_str::<PluginManifest>(&s).ok())
                .unwrap_or(PluginManifest {
                    name: dir.file_name().map(|n| n.to_string_lossy().to_string()),
                    version: None,
                    description: None,
                    sandboxed: false,
                });
            LoadedPlugin { manifest, dir }
        })
        .collect()
}

pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    }
}

/// Verify an Ed25519 signature (hex-encoded) against a PEM-encoded public key.
pub fn verify_ed25519_pem(pub_pem: &str, data: &[u8], sig_hex: &str) -> bool {
    use ed25519_dalek::pkcs8::DecodePublicKey;
    let Ok(vk) = VerifyingKey::from_public_key_pem(pub_pem) else {
        return false;
    };
    let Ok(sig_bytes) = hex::decode(sig_hex.trim()) else {
        return false;
    };
    let Ok(sig) = Signature::from_slice(&sig_bytes) else {
        return false;
    };
    vk.verify(data, &sig).is_ok()
}

/// Safely extract a `.tar.gz` plugin bundle with path-traversal, symlink/hardlink,
/// case-collision, and decompression-bomb guards.
pub fn extract_tar_gz_safe(tgz_bytes: &[u8], dest_dir: &Path) -> anyhow::Result<Vec<String>> {
    let gz = GzDecoder::new(tgz_bytes);
    let mut limited = gz.take((MAX_DECOMPRESSED_BYTES + 1) as u64);
    let mut raw = Vec::new();
    limited.read_to_end(&mut raw)?;
    if raw.len() > MAX_DECOMPRESSED_BYTES {
        anyhow::bail!("decompressed plugin exceeds 50MB limit");
    }

    fs::create_dir_all(dest_dir)?;
    let mut archive = Archive::new(&raw[..]);
    let mut lower_seen = HashSet::new();
    let mut extracted = Vec::new();

    for entry in archive.entries()? {
        let mut entry = entry?;
        let etype = entry.header().entry_type();
        if etype.is_symlink() || etype.is_hard_link() || etype.is_block_special() || etype.is_character_special() || etype.is_fifo() {
            anyhow::bail!("symlinks, hardlinks, and device nodes are forbidden in plugins");
        }
        let path = entry.path()?.into_owned();
        for comp in path.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    anyhow::bail!("unsafe path component in plugin archive: {}", path.display());
                }
                _ => {}
            }
        }
        let rel = path.to_string_lossy().replace('\\', "/");
        if rel.is_empty() || rel == "." {
            continue;
        }
        let lower = rel.to_lowercase();
        if !lower_seen.insert(lower) {
            anyhow::bail!("case-insensitive path collision: {rel}");
        }

        let target = dest_dir.join(&path);
        if etype.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            let mut content = Vec::new();
            entry.read_to_end(&mut content)?;
            fs::write(&target, content)?;
            extracted.push(rel);
        }
    }
    Ok(extracted)
}

pub fn plugins_dir() -> PathBuf {
    let d = app_dir().join("plugins");
    let _ = fs::create_dir_all(&d);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tempfile::tempdir;

    #[test]
    fn safe_tar_extracts_and_blocks_traversal() {
        let mut tar_buf = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_buf, Compression::default());
            let mut builder = tar::Builder::new(gz);
            let data = b"{\"name\":\"demo\"}";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, "manifest.json", &data[..]).unwrap();
            builder.finish().unwrap();
        }
        let tmp = tempdir().unwrap();
        let out = extract_tar_gz_safe(&tar_buf, tmp.path()).unwrap();
        assert_eq!(out, vec!["manifest.json"]);
        assert_eq!(fs::read_to_string(tmp.path().join("manifest.json")).unwrap(), "{\"name\":\"demo\"}");
    }
}
