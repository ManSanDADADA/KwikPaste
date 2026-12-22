//! 命令行。外壳认 NSIS 的开关（已发布的更新器按 Tauri 的写法拼参数），`/D=`、`_?=` 和 `/ARGS`
//! 取命令行原文的尾部：`/D=` 的目录可含空格不加引号；`/ARGS` 之后原样作为启动快贴的参数，
//! 不再二次转义。

use std::path::PathBuf;

use crate::registry::Scope;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Options {
    /// `/S`
    pub silent: bool,
    /// `/P`：只显示进度。
    pub passive: bool,
    /// `/R`：成功后启动快贴。
    pub restart: bool,
    /// `/UPDATE`：不新建快捷方式；卸载时保留快捷方式、开机自启和计划任务。
    pub update: bool,
    /// `/NS`
    pub no_shortcuts: bool,
    /// `/AllUsers`、`/CurrentUser`
    pub scope: Option<Scope>,
    /// `/D=<目录>`
    pub dir: Option<PathBuf>,
    /// `/ARGS` 之后的命令行原文。
    pub args: Option<String>,
    /// `_?=<目录>`：卸载程序就地同步运行（NSIS 语义）。
    pub in_place: Option<PathBuf>,
    /// `--setup`：主程序的安装界面入口。
    pub setup: bool,
    /// `--extracted <目录>`：提权重跑的外壳从这里取已解压的文件。
    pub extracted: Option<PathBuf>,
    /// `--plan <文件>`：提权重跑的外壳照这份计划安装。
    pub plan: Option<PathBuf>,
    /// `--from-temp <目录>`：卸载程序拷到临时目录后的那次运行。
    pub from_temp: Option<PathBuf>,
    /// `--selftest-setup-window <状态>`
    pub selftest_state: Option<String>,
    /// 不认识的参数，写日志后忽略。
    pub unknown: Vec<String>,
}

impl Options {
    /// 有没有界面：`/S` 没有，`/P` 只有进度。
    pub fn interactive(&self) -> bool {
        !self.silent && !self.passive
    }
}

/// 解析整条命令行（`GetCommandLineW` 的原文，含程序名）。
pub fn parse_command_line(line: &str) -> Options {
    parse(skip_program(line))
}

/// 解析程序名之后的部分。
pub fn parse(line: &str) -> Options {
    let mut options = Options::default();
    let mut pos = 0;
    loop {
        pos = skip_blanks(line, pos);
        if pos >= line.len() {
            break;
        }
        let tail = &line[pos..];
        if let Some(dir) = strip_prefix_ci(tail, "/D=") {
            options.dir = Some(PathBuf::from(dir.trim_end()));
            break;
        }
        if let Some(dir) = strip_prefix_ci(tail, "_?=") {
            options.in_place = Some(PathBuf::from(dir.trim_end()));
            break;
        }

        let (token, end) = next_token(line, pos);
        pos = end;
        let mut value = || {
            let (value, end) = next_token(line, skip_blanks(line, pos));
            pos = end;
            value
        };
        match token.to_ascii_lowercase().as_str() {
            "/s" => options.silent = true,
            "/p" => options.passive = true,
            "/r" => options.restart = true,
            "/update" => options.update = true,
            "/ns" => options.no_shortcuts = true,
            "/allusers" => options.scope = Some(Scope::AllUsers),
            "/currentuser" => options.scope = Some(Scope::CurrentUser),
            "/args" => {
                options.args = Some(line[pos..].trim().to_owned());
                break;
            }
            "--setup" => options.setup = true,
            "--extracted" => options.extracted = Some(PathBuf::from(value())),
            "--plan" => options.plan = Some(PathBuf::from(value())),
            "--from-temp" => options.from_temp = Some(PathBuf::from(value())),
            "--selftest-setup-window" => options.selftest_state = Some(value()),
            _ => options.unknown.push(token),
        }
    }
    options
}

/// 外壳把用户（或更新器）给的参数原样转给子进程时用：去掉内部参数，保留其余原文。
pub fn passthrough(options: &Options) -> String {
    let mut parts = Vec::new();
    for (on, switch) in [
        (options.silent, "/S"),
        (options.passive, "/P"),
        (options.restart, "/R"),
        (options.update, "/UPDATE"),
        (options.no_shortcuts, "/NS"),
    ] {
        if on {
            parts.push(switch.to_owned());
        }
    }
    match options.scope {
        Some(Scope::AllUsers) => parts.push("/AllUsers".to_owned()),
        Some(Scope::CurrentUser) => parts.push("/CurrentUser".to_owned()),
        None => {}
    }
    if let Some(args) = &options.args {
        parts.push("/ARGS".to_owned());
        if !args.is_empty() {
            parts.push(args.clone());
        }
    } else if let Some(dir) = &options.dir {
        parts.push(format!("/D={}", dir.display()));
    }
    parts.join(" ")
}

/// 按 Windows 命令行规则给一个参数加引号（与 Tauri 的 `escape_nsis_current_exe_arg` 相同，
/// 含空白、`/` 或为空时整体加引号）。
pub fn quote(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t' || c == '/');
    let mut out = String::with_capacity(arg.len() + 2);
    if needs_quotes {
        out.push('"');
    }
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                out.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        out.push(c);
    }
    if needs_quotes {
        out.extend(std::iter::repeat_n('\\', backslashes));
        out.push('"');
    }
    out
}

fn skip_program(line: &str) -> &str {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix('"') {
        return rest.find('"').map_or("", |end| &rest[end + 1..]);
    }
    line.find([' ', '\t']).map_or("", |end| &line[end..])
}

fn skip_blanks(line: &str, mut pos: usize) -> usize {
    while line[pos..].starts_with([' ', '\t']) {
        pos += 1;
    }
    pos
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// 从 `pos` 取一个参数（`CommandLineToArgvW` 的规则：反斜杠只在双引号前转义，引号内的 `""` 是一个引号）。
/// 返回参数和下一个位置。
pub fn next_token(line: &str, pos: usize) -> (String, usize) {
    let bytes = line.as_bytes();
    let mut i = skip_blanks(line, pos);
    let mut out = String::new();
    let mut quoted = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                let start = i;
                while i < bytes.len() && bytes[i] == b'\\' {
                    i += 1;
                }
                let count = i - start;
                if i < bytes.len() && bytes[i] == b'"' {
                    out.extend(std::iter::repeat_n('\\', count / 2));
                    if count % 2 == 1 {
                        out.push('"');
                        i += 1;
                    }
                } else {
                    out.extend(std::iter::repeat_n('\\', count));
                }
            }
            b'"' => {
                if quoted && bytes.get(i + 1) == Some(&b'"') {
                    out.push('"');
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
            }
            b' ' | b'\t' if !quoted => break,
            _ => {
                let c = line[i..].chars().next().unwrap_or_default();
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    (out, i)
}

/// 把命令行原文拆成参数（测试和日志用）。
pub fn split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        pos = skip_blanks(line, pos);
        if pos >= line.len() {
            return out;
        }
        let (token, end) = next_token(line, pos);
        out.push(token);
        pos = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 已发布更新器（`kwikpaste-updater/src/handoff/nsis.rs`）拼安装包参数的写法。
    fn updater_parameters(args: &[&str], silent: bool) -> String {
        [if silent { "/S" } else { "/P" }, "/R", "/UPDATE", "/ARGS"]
            .into_iter()
            .map(str::to_owned)
            .chain(args.iter().map(|arg| quote(arg)))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn updater_arguments_survive_the_round_trip() {
        let args = [
            "--auto-launch",
            "some space",
            "--arg=\"wrapped space\"",
            "C:\\my dir\\",
            "/S",
            "",
            "中文 参数",
        ];
        for silent in [true, false] {
            let options = parse(&updater_parameters(&args, silent));
            assert_eq!(options.silent, silent);
            assert_eq!(options.passive, !silent);
            assert!(options.restart && options.update);
            assert_eq!(split(options.args.as_deref().unwrap()), args);
        }

        let empty = parse(&updater_parameters(&[], false));
        assert_eq!(empty.args.as_deref(), Some(""));
    }

    #[test]
    fn raw_tails_keep_spaces() {
        let options = parse("/S /AllUsers /D=C:\\Program Files\\Kwik Paste");
        assert!(options.silent);
        assert_eq!(options.scope, Some(Scope::AllUsers));
        assert_eq!(
            options.dir,
            Some(PathBuf::from("C:\\Program Files\\Kwik Paste"))
        );

        let uninstall = parse("/P _?=C:\\Users\\a b\\AppData\\Local\\KwikPaste");
        assert!(uninstall.passive);
        assert_eq!(
            uninstall.in_place,
            Some(PathBuf::from("C:\\Users\\a b\\AppData\\Local\\KwikPaste"))
        );
    }

    #[test]
    fn internal_arguments_take_quoted_paths() {
        let options = parse_command_line(
            "\"C:\\Temp\\x y\\KwikPaste.exe\" --setup --plan \"C:\\Temp\\x y\\plan.json\" /p /ARGS --auto-launch",
        );
        assert!(options.setup && options.passive);
        assert_eq!(
            options.plan,
            Some(PathBuf::from("C:\\Temp\\x y\\plan.json"))
        );
        assert_eq!(options.args.as_deref(), Some("--auto-launch"));

        let bare = parse_command_line("setup.exe --extracted C:\\t\\a /Weird");
        assert_eq!(bare.extracted, Some(PathBuf::from("C:\\t\\a")));
        assert_eq!(bare.unknown, ["/Weird"]);
        assert_eq!(
            parse_command_line("\"C:\\a b\\setup.exe\""),
            Options::default()
        );
    }

    #[test]
    fn passthrough_drops_internal_arguments() {
        let options = parse("--setup --plan p.json /P /R /UPDATE /ARGS --auto-launch \"a b\"");
        assert_eq!(
            passthrough(&options),
            "/P /R /UPDATE /ARGS --auto-launch \"a b\""
        );
        let options = parse("/S /NS /D=C:\\a b");
        assert_eq!(passthrough(&options), "/S /NS /D=C:\\a b");
    }
}
