//! 编译时校验原生文案，把两个语言包合并为一份按键排序的字符串表。

use std::collections::BTreeMap;

pub const NAMESPACES: &[&str] = &[
    "common",
    "commands",
    "clipboard",
    "preferences",
    "preview",
    "gallery",
    "onboarding",
];

/// 叶子之间用 NUL 分隔。缺失与合法的空文案分开表示，供英文复数回退到中文。
pub fn compile(mut read: impl FnMut(&str, &str) -> String) -> Result<String, String> {
    let mut messages = BTreeMap::new();
    for (index, language) in ["zh-CN", "en-US"].into_iter().enumerate() {
        for &namespace in NAMESPACES {
            let json = read(language, namespace);
            let value = serde_json::from_str(&json)
                .map_err(|error| format!("{language}/{namespace}.json: {error}"))?;
            flatten(&mut messages, index, namespace, &value)?;
        }
    }

    let mut out = String::new();
    for (key, translations) in messages {
        out.push_str(&key);
        out.push('\0');
        for text in translations {
            out.push_str(text.as_deref().unwrap_or("\x01"));
            out.push('\0');
        }
    }
    Ok(out)
}

/// 命名空间后用冒号，其余层级用点，和界面调用的键保持一致。
fn flatten(
    messages: &mut BTreeMap<String, [Option<String>; 2]>,
    index: usize,
    prefix: &str,
    value: &serde_json::Value,
) -> Result<(), String> {
    match value {
        serde_json::Value::Object(map) => {
            let separator = if prefix.contains(':') { '.' } else { ':' };
            for (key, child) in map {
                flatten(messages, index, &format!("{prefix}{separator}{key}"), child)?;
            }
        }
        serde_json::Value::String(text)
            if !prefix.contains('\0') && !text.contains('\0') && text != "\x01" =>
        {
            let slot = &mut messages.entry(prefix.into()).or_default()[index];
            if slot.replace(text.clone()).is_some() {
                return Err(format!("duplicate translation: {prefix}"));
            }
        }
        _ => return Err(format!("invalid translation: {prefix}")),
    }
    Ok(())
}
