//! Interactive suite authoring (`zbmk init`).
//!
//! A [`Prompter`] asks the questions; the default uses stdin/stdout. Tests inject a
//! [`ScriptedPrompter`] so the flow can be checked without a terminal.

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::path::Path;

use crate::config::{
    Benchmark, BenchmarkKind, DeclaredStatus, Expect, LoadSettings, MissingStatus, N2nMatch,
    N2nMessage, N2nSettings, N2nTransport, Profile, RuntimeConfig, RuntimeKind, Suite,
};
use crate::n2n::{N2N_DEFAULT_CONCURRENCY, N2N_DEFAULT_COUNT, N2N_DEFAULT_EXCHANGE_TIMEOUT_MS};

/// Extension of the JSON suite format; any other supported extension is written as TOML.
const JSON_EXTENSION: &str = "json";

/// Reads one answer to a prompt.
pub trait Prompter {
    fn ask(&mut self, prompt: &str, default: Option<&str>) -> Result<String, String>;
}

/// Prompter that prints to `writer` and reads lines from `reader`.
pub struct IoPrompter<R, W> {
    reader: R,
    writer: W,
}

impl<R: BufRead, W: Write> IoPrompter<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self { reader, writer }
    }
}

impl<R: BufRead, W: Write> Prompter for IoPrompter<R, W> {
    fn ask(&mut self, prompt: &str, default: Option<&str>) -> Result<String, String> {
        match default {
            Some(value) if !value.is_empty() => {
                write!(self.writer, "{prompt} [{value}]: ").map_err(io_err)?;
            }
            _ => write!(self.writer, "{prompt}: ").map_err(io_err)?,
        }
        self.writer.flush().map_err(io_err)?;
        let mut line = String::new();
        self.reader.read_line(&mut line).map_err(io_err)?;
        let trimmed = line.trim_end_matches(['\n', '\r']).trim().to_owned();
        if trimmed.is_empty() {
            Ok(default.unwrap_or("").to_owned())
        } else {
            Ok(trimmed)
        }
    }
}

fn io_err(err: io::Error) -> String {
    format!("interactive prompt: {err}")
}

/// Answers supplied in advance (for tests, or a scripted stdin file).
pub struct ScriptedPrompter {
    answers: VecDeque<String>,
}

impl ScriptedPrompter {
    pub fn new(answers: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            answers: answers.into_iter().map(Into::into).collect(),
        }
    }
}

impl Prompter for ScriptedPrompter {
    fn ask(&mut self, prompt: &str, default: Option<&str>) -> Result<String, String> {
        self.answers
            .pop_front()
            .ok_or_else(|| format!("no scripted answer left for `{prompt}` (default {default:?})"))
    }
}

/// Walks through a suite and returns it. The caller writes the file.
pub fn collect_suite(prompter: &mut dyn Prompter) -> Result<Suite, String> {
    let name = required(prompter, "Suite name", None)?;
    let description = optional(prompter, "Description", None)?;
    let profile = parse_profile(&ask(
        prompter,
        "Profile (server or mobile)",
        Some("server"),
    )?)?;

    let mut runtimes = Vec::new();
    loop {
        runtimes.push(collect_runtime(prompter, runtimes.len() + 1)?);
        if !yes(prompter, "Add another runtime?", false)? {
            break;
        }
    }

    let mut benchmarks = Vec::new();
    loop {
        benchmarks.push(collect_benchmark(prompter, benchmarks.len() + 1)?);
        if !yes(prompter, "Add another benchmark?", false)? {
            break;
        }
    }

    Ok(Suite {
        schema: Some("../schema/zbmk-suite.schema.json".to_owned()),
        name,
        description,
        profile,
        defaults: Default::default(),
        runtimes,
        tools: Vec::new(),
        record_env: Vec::new(),
        benchmarks,
    })
}

/// Serializes `suite` in the format of `path`'s extension (pretty JSON for `.json`, pretty
/// TOML otherwise) and writes it there. Refuses to overwrite.
pub fn write_suite(suite: &Suite, path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "refusing to overwrite existing file {}",
            path.display()
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    let text = if path.extension().is_some_and(|ext| ext == JSON_EXTENSION) {
        serde_json::to_string_pretty(suite)
            .map(|text| text + "\n")
            .map_err(|err| format!("serialize suite: {err}"))?
    } else {
        toml::to_string_pretty(suite).map_err(|err| format!("serialize suite: {err}"))?
    };
    // Confirm the file we would write still parses as a suite.
    crate::config::parse(path, &text)
        .map_err(|err| format!("written suite would be invalid: {err}"))?;
    std::fs::write(path, text).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

fn collect_runtime(prompter: &mut dyn Prompter, index: usize) -> Result<RuntimeConfig, String> {
    let name = required(prompter, &format!("Runtime {index} name"), None)?;
    let kind = parse_runtime_kind(&ask(
        prompter,
        "Runtime kind (cli, wasmtime, wasmer, wasm3, wasmedge, kwa)",
        Some("cli"),
    )?)?;
    let mut command = Vec::new();
    let mut binary = None;
    let mut version_args = None;
    if kind == RuntimeKind::Cli {
        command = split_command(&required(
            prompter,
            "CLI command (space-separated, use {args} for the benchmark arguments)",
            Some("/bin/sh -c {args}"),
        )?)?;
        version_args = Some(Vec::new());
    } else {
        let answer = ask(prompter, "Binary (empty = default name on PATH)", Some(""))?;
        if !answer.is_empty() {
            binary = Some(answer);
        }
    }
    Ok(RuntimeConfig {
        name,
        kind,
        binary,
        args: Vec::new(),
        command,
        version_args,
        size_path: None,
        group: None,
        status: DeclaredStatus::Auto,
        reason: None,
        on_missing: MissingStatus::Unavailable,
        precompile: None,
        serve_args: Vec::new(),
        require_target: None,
    })
}

fn collect_benchmark(prompter: &mut dyn Prompter, index: usize) -> Result<Benchmark, String> {
    let name = required(prompter, &format!("Benchmark {index} name"), None)?;
    let kind = parse_bench_kind(&ask(
        prompter,
        "Kind (invoke, http_load, n2n)",
        Some("invoke"),
    )?)?;
    let mut bench = Benchmark {
        name,
        kind,
        module: None,
        export: None,
        args: Vec::new(),
        ops_per_run: None,
        runtimes: Vec::new(),
        warmups: None,
        runs: None,
        timeout_ms: None,
        expect: Expect::default(),
        load: None,
        n2n: None,
    };
    match kind {
        BenchmarkKind::Invoke => {
            bench.module = optional(prompter, "Module path (empty for a CLI)", None)?;
            bench.export = optional(prompter, "Export (empty for a CLI)", None)?;
            let args = ask(prompter, "Arguments (space-separated)", Some(""))?;
            if !args.is_empty() {
                bench.args = split_command(&args)?;
            }
            bench.expect.stdout =
                optional(prompter, "Expected stdout (empty = do not check)", None)?;
            bench.expect.stderr =
                optional(prompter, "Expected stderr (empty = do not check)", None)?;
            let exit = ask(prompter, "Expected exit code", Some("0"))?;
            bench.expect.exit_code = exit
                .parse()
                .map_err(|_| format!("exit code must be an integer, got `{exit}`"))?;
        }
        BenchmarkKind::HttpLoad => {
            bench.module = Some(required(prompter, "HTTP guest module path", None)?);
            let mut load = LoadSettings::default();
            if let Some(body) = optional(prompter, "Expected body (empty = any)", None)? {
                load.expected_body = Some(body);
            }
            bench.load = Some(load);
        }
        BenchmarkKind::N2n => {
            let transport =
                parse_transport(&ask(prompter, "Transport (tcp or stdio)", Some("stdio"))?)?;
            let command = split_command(&required(
                prompter,
                "Node command (space-separated; {addr} and {port} for TCP)",
                None,
            )?)?;
            let peer = optional(
                prompter,
                "Peer command (empty = zbmk is the peer; TCP only)",
                None,
            )?;
            let peer_command = match peer {
                Some(text) => Some(split_command(&text)?),
                None => None,
            };
            let count = parse_u32(&ask(
                prompter,
                "Count",
                Some(&N2N_DEFAULT_COUNT.to_string()),
            )?)?;
            let concurrency = parse_u32(&ask(
                prompter,
                "Concurrency",
                Some(&N2N_DEFAULT_CONCURRENCY.to_string()),
            )?)?;
            let exchange_timeout_ms = parse_u64(&ask(
                prompter,
                "Exchange timeout (ms)",
                Some(&N2N_DEFAULT_EXCHANGE_TIMEOUT_MS.to_string()),
            )?)?;
            let mut messages = Vec::new();
            loop {
                let send = required(
                    prompter,
                    "Message to send (include \\n for a newline)",
                    None,
                )?;
                let expect = required(prompter, "Expected reply", None)?;
                let match_mode =
                    parse_match(&ask(prompter, "Match (exact or line)", Some("line"))?)?;
                messages.push(N2nMessage {
                    send: unescape_newlines(&send),
                    expect: unescape_newlines(&expect),
                    match_mode,
                });
                if !yes(prompter, "Add another message?", false)? {
                    break;
                }
            }
            bench.n2n = Some(N2nSettings {
                command,
                peer_command,
                transport,
                messages,
                count,
                concurrency,
                exchange_timeout_ms,
                ready_timeout_ms: crate::n2n::N2N_DEFAULT_READY_TIMEOUT_MS,
            });
        }
    }
    Ok(bench)
}

fn ask(prompter: &mut dyn Prompter, prompt: &str, default: Option<&str>) -> Result<String, String> {
    prompter.ask(prompt, default)
}

fn required(
    prompter: &mut dyn Prompter,
    prompt: &str,
    default: Option<&str>,
) -> Result<String, String> {
    let value = prompter.ask(prompt, default)?;
    if value.is_empty() {
        Err(format!("`{prompt}` is required"))
    } else {
        Ok(value)
    }
}

fn optional(
    prompter: &mut dyn Prompter,
    prompt: &str,
    default: Option<&str>,
) -> Result<Option<String>, String> {
    let value = prompter.ask(prompt, default)?;
    if value.is_empty() {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

fn yes(prompter: &mut dyn Prompter, prompt: &str, default: bool) -> Result<bool, String> {
    let hint = if default { "Y/n" } else { "y/N" };
    let answer = prompter.ask(
        &format!("{prompt} [{hint}]"),
        Some(if default { "y" } else { "n" }),
    )?;
    match answer.to_ascii_lowercase().as_str() {
        "" => Ok(default),
        "y" | "yes" => Ok(true),
        "n" | "no" => Ok(false),
        other => Err(format!("expected y or n, got `{other}`")),
    }
}

fn split_command(text: &str) -> Result<Vec<String>, String> {
    let parts: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    if parts.is_empty() {
        Err("command must not be empty".to_owned())
    } else {
        Ok(parts)
    }
}

fn unescape_newlines(text: &str) -> String {
    text.replace("\\n", "\n").replace("\\r", "\r")
}

fn parse_profile(text: &str) -> Result<Profile, String> {
    match text {
        "server" => Ok(Profile::Server),
        "mobile" => Ok(Profile::Mobile),
        other => Err(format!("unknown profile `{other}` (server or mobile)")),
    }
}

fn parse_runtime_kind(text: &str) -> Result<RuntimeKind, String> {
    match text {
        "cli" => Ok(RuntimeKind::Cli),
        "wasmtime" => Ok(RuntimeKind::Wasmtime),
        "wasmer" => Ok(RuntimeKind::Wasmer),
        "wasm3" => Ok(RuntimeKind::Wasm3),
        "wasmedge" => Ok(RuntimeKind::Wasmedge),
        "kwa" => Ok(RuntimeKind::Kwa),
        other => Err(format!("unknown runtime kind `{other}`")),
    }
}

fn parse_bench_kind(text: &str) -> Result<BenchmarkKind, String> {
    match text {
        "invoke" | "command" => Ok(BenchmarkKind::Invoke),
        "http_load" | "http" => Ok(BenchmarkKind::HttpLoad),
        "n2n" => Ok(BenchmarkKind::N2n),
        other => Err(format!(
            "unknown benchmark kind `{other}` (invoke, http_load, n2n)"
        )),
    }
}

fn parse_transport(text: &str) -> Result<N2nTransport, String> {
    match text {
        "tcp" => Ok(N2nTransport::Tcp),
        "stdio" => Ok(N2nTransport::Stdio),
        other => Err(format!("unknown transport `{other}` (tcp or stdio)")),
    }
}

fn parse_match(text: &str) -> Result<N2nMatch, String> {
    match text {
        "exact" => Ok(N2nMatch::Exact),
        "line" => Ok(N2nMatch::Line),
        other => Err(format!("unknown match `{other}` (exact or line)")),
    }
}

fn parse_u32(text: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| format!("expected a positive integer, got `{text}`"))
}

fn parse_u64(text: &str) -> Result<u64, String> {
    text.parse()
        .map_err(|_| format!("expected a positive integer, got `{text}`"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn out_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/zbmk-interactive-tests")
    }

    fn scripted_n2n() -> ScriptedPrompter {
        ScriptedPrompter::new([
            "demo",                 // name
            "a node echo",          // description
            "server",               // profile
            "sh",                   // runtime name
            "cli",                  // kind
            "/bin/sh -c {args}",    // command
            "n",                    // another runtime?
            "echo-stdio",           // bench name
            "n2n",                  // kind
            "stdio",                // transport
            "/bin/sh -c echo-node", // command (placeholder)
            "",                     // peer
            "4",                    // count
            "2",                    // concurrency
            "1000",                 // timeout
            "hello\\n",             // send
            "hello\\n",             // expect
            "line",                 // match
            "n",                    // another message?
            "n",                    // another bench?
        ])
    }

    #[test]
    fn scripted_n2n_flow_builds_a_valid_suite() {
        let mut prompter = scripted_n2n();
        let suite = collect_suite(&mut prompter).unwrap();
        assert_eq!(suite.name, "demo");
        assert_eq!(suite.description.as_deref(), Some("a node echo"));
        assert_eq!(suite.profile, Profile::Server);
        assert_eq!(suite.runtimes[0].kind, RuntimeKind::Cli);
        assert_eq!(suite.runtimes[0].command, vec!["/bin/sh", "-c", "{args}"]);
        assert_eq!(suite.benchmarks[0].kind, BenchmarkKind::N2n);
        let n2n = suite.benchmarks[0].n2n.as_ref().unwrap();
        assert_eq!(n2n.transport, N2nTransport::Stdio);
        assert_eq!(n2n.count, 4);
        assert_eq!(n2n.concurrency, 2);
        assert_eq!(n2n.messages[0].send, "hello\n");
        assert_eq!(n2n.messages[0].match_mode, N2nMatch::Line);
    }

    #[test]
    fn scripted_invoke_and_http_kinds() {
        let mut prompter = ScriptedPrompter::new([
            "two-kinds",
            "",
            "mobile",
            "sh",
            "cli",
            "/bin/sh -c {args}",
            "n",
            "count",
            "invoke",
            "", // module
            "", // export
            "echo hi",
            "hi",
            "",
            "0",
            "y", // another bench
            "hello-http",
            "http",
            "../guests/http_hello.wasm",
            "hello",
            "n",
        ]);
        let suite = collect_suite(&mut prompter).unwrap();
        assert_eq!(suite.profile, Profile::Mobile);
        assert_eq!(suite.benchmarks[0].kind, BenchmarkKind::Invoke);
        assert_eq!(suite.benchmarks[0].args, vec!["echo", "hi"]);
        assert_eq!(suite.benchmarks[0].expect.stdout.as_deref(), Some("hi"));
        assert_eq!(suite.benchmarks[1].kind, BenchmarkKind::HttpLoad);
        assert_eq!(
            suite.benchmarks[1]
                .load
                .as_ref()
                .unwrap()
                .expected_body
                .as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn unknown_kind_is_an_error() {
        let mut prompter = ScriptedPrompter::new([
            "x",
            "",
            "server",
            "sh",
            "cli",
            "/bin/sh -c {args}",
            "n",
            "oops",
            "not-a-kind",
        ]);
        let err = collect_suite(&mut prompter).unwrap_err();
        assert!(err.contains("unknown benchmark kind"), "{err}");
    }

    #[test]
    fn write_suite_round_trips_and_refuses_to_overwrite() {
        let mut prompter = scripted_n2n();
        let suite = collect_suite(&mut prompter).unwrap();
        let dir = out_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("demo.toml");
        let _ = std::fs::remove_file(&path);
        write_suite(&suite, &path).unwrap();
        let loaded = crate::config::load(&path).unwrap();
        assert_eq!(loaded.suite.name, "demo");
        assert_eq!(loaded.suite.benchmarks[0].kind, BenchmarkKind::N2n);
        let err = write_suite(&suite, &path).unwrap_err();
        assert!(err.contains("refusing to overwrite"), "{err}");
    }

    #[test]
    fn json_path_gets_a_json_suite() {
        let suite = collect_suite(&mut scripted_n2n()).unwrap();
        let dir = out_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("demo.json");
        let _ = std::fs::remove_file(&path);
        write_suite(&suite, &path).unwrap();
        let loaded = crate::config::load(&path).unwrap();
        assert_eq!(loaded.suite, suite);
    }

    #[test]
    fn io_prompter_uses_defaults_on_empty_lines() {
        let input = "  \n";
        let mut output = Vec::new();
        let mut prompter = IoPrompter::new(input.as_bytes(), &mut output);
        let got = prompter.ask("Name", Some("demo")).unwrap();
        assert_eq!(got, "demo");
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Name [demo]:"), "{text}");
    }
}
