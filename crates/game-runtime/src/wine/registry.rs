//! Direct, atomic updates to Wine `.reg` files (`user.reg` / `system.reg`)
//! without spawning an extra `reg.exe` / `regedit.exe` process.
use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Suppresses Wine's interactive crash dialog (`HKCU\Software\Wine\WineDbg\ShowCrashDialog = "0"`)
/// so a crashing game exits cleanly and lets Obelisk capture diagnostics rather than
/// hanging behind an invisible or orphaned popup window.
pub(crate) fn disable_crash_dialog(prefix: &Path) {
    let user_reg = prefix.join("user.reg");
    if !user_reg.is_file() {
        return;
    }
    let _ = upsert_string_value(
        &user_reg,
        r"[Software\\Wine\\WineDbg]",
        "ShowCrashDialog",
        "0",
    );
}

/// Points DirectShow's Color Space Converter (`CLSID_Colour`) at our
/// lightweight `obelisk_csc.dll` in `system32` so RGB24 V4L2 camera streams
/// connect cleanly to apps (like Unity 6 `WebCamTexture`) that request RGB32.
pub(crate) fn register_color_space_converter(prefix: &Path) {
    let system_reg = prefix.join("system.reg");
    if !system_reg.is_file() {
        return;
    }
    let section = r"[Software\\Classes\\CLSID\\{1643E180-90F5-11CE-97D5-00AA0055595A}\\InprocServer32]";
    let _ = upsert_default_value(&system_reg, section, r"C:\windows\system32\obelisk_csc.dll");
    let _ = upsert_string_value(&system_reg, section, "ThreadingModel", "Both");
}

/// Inserts or updates the default `@="value"` entry inside `section` of a Wine
/// `.reg` file (`user.reg` or `system.reg`), writing the result atomically.
pub(crate) fn upsert_default_value(reg_file: &Path, section: &str, value: &str) -> io::Result<()> {
    let text = fs::read_to_string(reg_file)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let escaped_value = value.replace('\\', "\\\\").replace('"', "\\\"");
    let value_line = format!("@=\"{escaped_value}\"");
    let updated = upsert_entry_in_text(&text, section, "@=", &value_line, now);
    if updated != text {
        obelisk_core::write_atomic(reg_file, updated.as_bytes())?;
    }
    Ok(())
}

/// Inserts or updates a string value `"name"="value"` inside `section` of a Wine
/// `.reg` file (`user.reg` or `system.reg`), writing the result atomically.
pub(crate) fn upsert_string_value(
    reg_file: &Path,
    section: &str,
    name: &str,
    value: &str,
) -> io::Result<()> {
    let text = fs::read_to_string(reg_file)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let escaped_value = value.replace('\\', "\\\\").replace('"', "\\\"");
    let value_line = format!("\"{name}\"=\"{escaped_value}\"");
    let key_prefix = format!("\"{}\"=", name.to_ascii_lowercase());
    let updated = upsert_entry_in_text(&text, section, &key_prefix, &value_line, now);
    if updated != text {
        obelisk_core::write_atomic(reg_file, updated.as_bytes())?;
    }
    Ok(())
}

/// Removes `"name"=...` inside `section` of a Wine `.reg` file if present.
pub(crate) fn remove_value(reg_file: &Path, section: &str, name: &str) -> io::Result<()> {
    let text = fs::read_to_string(reg_file)?;
    let updated = remove_value_in_text(&text, section, name);
    if updated != text {
        obelisk_core::write_atomic(reg_file, updated.as_bytes())?;
    }
    Ok(())
}

fn upsert_entry_in_text(
    text: &str,
    section_header: &str,
    key_prefix: &str,
    value_line: &str,
    now: u64,
) -> String {
    let section_prefix = section_header.trim_end_matches(']').to_ascii_lowercase();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();

    let mut found_section = None;
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with(&section_prefix)
            && lower.as_bytes().get(section_prefix.len()) == Some(&b']')
        {
            found_section = Some(idx);
            break;
        }
    }

    if let Some(sec_idx) = found_section {
        let mut end = sec_idx + 1;
        while end < lines.len() && !lines[end].starts_with('[') {
            end += 1;
        }
        for line in &mut lines[sec_idx + 1..end] {
            if line.to_ascii_lowercase().starts_with(&key_prefix) {
                if *line == value_line {
                    return text.to_owned();
                }
                *line = value_line.to_owned();
                let mut out = lines.join("\n");
                out.push('\n');
                return out;
            }
        }
        lines.insert(sec_idx + 1, value_line.to_owned());
        let mut out = lines.join("\n");
        out.push('\n');
        return out;
    }

    let mut out = text.to_owned();
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!("\n{section_header} {now}\n{value_line}\n"));
    out
}

fn remove_value_in_text(text: &str, section_header: &str, key_name: &str) -> String {
    let section_prefix = section_header.trim_end_matches(']').to_ascii_lowercase();
    let key_prefix = format!("\"{}\"=", key_name.to_ascii_lowercase());
    let mut in_section = false;
    let mut changed = false;
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.starts_with('[') {
            let lower = line.to_ascii_lowercase();
            in_section = lower.starts_with(&section_prefix)
                && lower.as_bytes().get(section_prefix.len()) == Some(&b']');
        } else if in_section && line.to_ascii_lowercase().starts_with(&key_prefix) {
            changed = true;
            continue;
        }
        kept.push(line);
    }
    if !changed {
        return text.to_owned();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn disable_crash_dialog_inserts_and_is_idempotent() {
        let dir = tempdir().unwrap();
        let user_reg = dir.path().join("user.reg");
        fs::write(&user_reg, "WINE REGISTRY Version 2\n").unwrap();

        disable_crash_dialog(dir.path());
        let first = fs::read_to_string(&user_reg).unwrap();
        assert!(first.contains(r"[Software\\Wine\\WineDbg]"));
        assert!(first.contains("\"ShowCrashDialog\"=\"0\""));

        disable_crash_dialog(dir.path());
        let second = fs::read_to_string(&user_reg).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn upsert_updates_existing_key_case_insensitively() {
        let dir = tempdir().unwrap();
        let reg = dir.path().join("system.reg");
        fs::write(
            &reg,
            "WINE REGISTRY Version 2\n\n[Software\\\\NVIDIA Corporation\\\\Global\\\\NGXCore] 123\n\"fullpath\"=\"D:\\\\old\"\n",
        )
        .unwrap();

        upsert_string_value(
            &reg,
            r"[Software\\NVIDIA Corporation\\Global\\NGXCore]",
            "FullPath",
            r"C:\windows\system32",
        )
        .unwrap();
        let text = fs::read_to_string(&reg).unwrap();
        assert!(text.contains(r#""FullPath"="C:\\windows\\system32""#));
        assert!(!text.contains("old"));

        remove_value(
            &reg,
            r"[Software\\NVIDIA Corporation\\Global\\NGXCore]",
            "FullPath",
        )
        .unwrap();
        let removed = fs::read_to_string(&reg).unwrap();
        assert!(!removed.contains("FullPath"));
    }

    #[test]
    fn register_color_space_converter_rewrites_default_value_and_is_idempotent() {
        let dir = tempdir().unwrap();
        let reg = dir.path().join("system.reg");
        fs::write(
            &reg,
            "WINE REGISTRY Version 2\n\n[Software\\\\Classes\\\\CLSID\\\\{1643E180-90F5-11CE-97D5-00AA0055595A}\\\\InprocServer32] 123\n@=\"C:\\\\windows\\\\system32\\\\quartz.dll\"\n\"ThreadingModel\"=\"Both\"\n",
        )
        .unwrap();

        register_color_space_converter(dir.path());
        let first = fs::read_to_string(&reg).unwrap();
        assert!(first.contains(r#"@="C:\\windows\\system32\\obelisk_csc.dll""#));
        assert!(!first.contains("quartz.dll"));

        register_color_space_converter(dir.path());
        let second = fs::read_to_string(&reg).unwrap();
        assert_eq!(first, second);
    }
}
