use std::collections::HashMap;

use common::store_ext::StoreExt2;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DealConfig {
    pub st: i32,
    pub dk: i32,
    pub merchant_id: u16,
    pub merchant_name: String,
    pub mc: u8,
    pub patience: i32,
    pub fields: HashMap<String, String>,
}

impl DealConfig {
    pub fn parse(text: &str) -> Self {
        let mut fields = HashMap::new();
        let mut section = false;
        let mut begin = false;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == ';' {
                for ch in chars.by_ref() { if ch == '\n' { break; } }
                continue;
            }
            if ch.is_whitespace() || ch == ',' { continue; }
            if ch == '$' {
                for ch in chars.by_ref() { if ch == '&' { break; } }
                continue;
            }
            let mut key = String::from(ch);
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() || next == ',' || next == '$' || next == ';' { break; }
                key.push(chars.next().unwrap());
            }
            if key.eq_ignore_ascii_case("begin") { begin = true; continue; }
            if begin {
                if key.eq_ignore_ascii_case("sec1") { section = true; }
                begin = false;
                continue;
            }
            if key.eq_ignore_ascii_case("end") { if section { break; } continue; }
            if !section { continue; }
            let mut value = String::new();
            while let Some(&next) = chars.peek() {
                if next == '$' {
                    chars.next();
                    for ch in chars.by_ref() { if ch == '&' { break; } value.push(ch); }
                    break;
                }
                if next == ';' || next == '\n' { break; }
                chars.next();
            }
            fields.insert(key.to_ascii_lowercase(), value);
        }
        let value = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
        Self {
            st: value("st").parse().unwrap_or(0),
            dk: value("dk").parse().unwrap_or(0),
            merchant_id: value("m_id").parse().unwrap_or(0),
            merchant_name: value("m_name").to_string(),
            mc: value("mc").parse().unwrap_or(0),
            patience: value("patience").parse().unwrap_or(0),
            fields,
        }
    }

    pub fn load(vfs: &mini_fs::MiniFs, path: &str) -> anyhow::Result<Self> {
        let path = path.replace('\\', "/");
        anyhow::ensure!(!path.is_empty() && !path.split('/').any(|part| part == ".." || part.contains(':')), "invalid Deal config path");
        let path = format!("/basedata/basedata/{}", path.trim_start_matches('/'));
        let text = vfs.read_to_end_from_gbk(path).map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Self::parse(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_deal_sec1_st_fields_and_quoted_text() {
        let config = DealConfig::parse("Begin,sec1\nST $1&\nDK $2&\nM_ID $42&\nM_Name $Merchant, name&\nMC $3&\nPatience $7&\nBeginTalk $hello; world&\nEnd");
        assert_eq!(config.st, 1);
        assert_eq!(config.dk, 2);
        assert_eq!(config.merchant_id, 42);
        assert_eq!(config.merchant_name, "Merchant, name");
        assert_eq!(config.mc, 3);
        assert_eq!(config.patience, 7);
        assert_eq!(config.fields["begintalk"], "hello; world");
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_deal_sec1_configs_parse() {
        use mini_fs::{EntryKind, Store};
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        fn walk(vfs: &mini_fs::MiniFs, path: &str, found: &mut Vec<String>) {
            let Ok(entries) = vfs.entries_path(std::path::Path::new(path)) else { return };
            for entry in entries.flatten() {
                let name = std::path::Path::new(&entry.name).file_name().unwrap().to_string_lossy();
                let child = format!("{path}/{name}");
                if entry.kind == EntryKind::Dir { walk(vfs, &child, found); }
                else if name.to_ascii_lowercase().ends_with(".txt") {
                    if let Ok(text) = vfs.read_to_end_from_gbk(&child) {
                        if text.contains("M_Name") && text.contains("ST") {
                            let config = DealConfig::parse(&text);
                            if !config.merchant_name.is_empty() { found.push(child); }
                        }
                    }
                }
            }
        }
        let mut found = vec![];
        walk(&vfs, "/basedata/basedata/DealScript", &mut found);
        assert!(!found.is_empty(), "shipped DealScript must contain a sec1 merchant config");
        let config = DealConfig::load(&vfs, "DealScript/AnyShop/q01any.txt").unwrap();
        assert!(!config.merchant_name.is_empty());
        eprintln!("Deal configs: {found:?}");
    }
}
