//! Turns a benchmark into a command line for one runtime. The [`Runtime`] trait is the
//! extension point; [`CliRuntime`] runs any program from a template, and [`WasmRuntime`]
//! covers the five built-in Wasm CLIs. Also finds executables on `PATH`.

use std::path::{Path, PathBuf};

use crate::config::{RuntimeConfig, RuntimeKind};

/// The flag most CLIs print their version with.
pub const DEFAULT_VERSION_FLAG: &str = "--version";
/// `cli` template item replaced by the benchmark's arguments.
pub const ARGS_PLACEHOLDER: &str = "{args}";
/// `cli` template text replaced by the module path.
pub const MODULE_PLACEHOLDER: &str = "{module}";
/// `cli` template text replaced by the export name.
pub const EXPORT_PLACEHOLDER: &str = "{export}";
/// Precompile / serve template text replaced by the artifact path.
pub const OUTPUT_PLACEHOLDER: &str = "{output}";
/// Serve template text replaced by `host:port`.
pub const ADDR_PLACEHOLDER: &str = "{addr}";

/// What one benchmark asks a runtime to do.
#[derive(Debug, Clone, Copy)]
pub struct Invocation<'a> {
    pub module: Option<&'a Path>,
    pub export: Option<&'a str>,
    pub args: &'a [String],
}

/// A runtime adapter.
pub trait Runtime {
    /// Name from the suite.
    fn name(&self) -> &str;
    /// The adapter kind.
    fn kind(&self) -> RuntimeKind;
    /// Executable as written in the suite (a name or a path).
    fn program(&self) -> &str;
    /// Arguments that print the version; empty when the runtime has no version flag.
    fn version_args(&self) -> Vec<String>;
    /// Arguments (without the program) that run `invocation`, or why it cannot run here.
    fn command_line(&self, invocation: &Invocation<'_>) -> Result<Vec<String>, String>;
}

/// One of the built-in Wasm runtimes.
#[derive(Debug, Clone)]
pub struct WasmRuntime {
    name: String,
    kind: RuntimeKind,
    program: String,
    extra_args: Vec<String>,
    version_args: Option<Vec<String>>,
}

impl Runtime for WasmRuntime {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> RuntimeKind {
        self.kind
    }

    fn program(&self) -> &str {
        &self.program
    }

    fn version_args(&self) -> Vec<String> {
        match (&self.version_args, self.kind) {
            (Some(args), _) => args.clone(),
            // `kwa` has no version flag; its binary hash identifies the build.
            (None, RuntimeKind::Kwa) => Vec::new(),
            (None, _) => vec![DEFAULT_VERSION_FLAG.to_owned()],
        }
    }

    fn command_line(&self, invocation: &Invocation<'_>) -> Result<Vec<String>, String> {
        let module = invocation
            .module
            .ok_or("the benchmark has no `module`")?
            .display()
            .to_string();
        let export = invocation
            .export
            .ok_or("the benchmark has no `export`")?
            .to_owned();
        let extra = self.extra_args.iter().cloned();
        let args = invocation.args.iter().cloned();
        let line: Vec<String> = match self.kind {
            RuntimeKind::Wasmtime | RuntimeKind::Wasmer => ["run".to_owned()]
                .into_iter()
                .chain(extra)
                .chain(["--invoke".to_owned(), export, module])
                .chain(args)
                .collect(),
            RuntimeKind::Wasm3 => extra
                .chain(["--func".to_owned(), export, module])
                .chain(args)
                .collect(),
            RuntimeKind::Wasmedge => ["--reactor".to_owned()]
                .into_iter()
                .chain(extra)
                .chain([module, export])
                .chain(args)
                .collect(),
            RuntimeKind::Kwa => ["run".to_owned()]
                .into_iter()
                .chain(extra)
                .chain([module, export])
                .chain(args)
                .collect(),
            RuntimeKind::Cli => return Err("a `cli` runtime is not a Wasm runtime".to_owned()),
        };
        Ok(line)
    }
}

/// Any program, driven by a command template.
#[derive(Debug, Clone)]
pub struct CliRuntime {
    name: String,
    program: String,
    template: Vec<String>,
    version_args: Option<Vec<String>>,
}

impl Runtime for CliRuntime {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> RuntimeKind {
        RuntimeKind::Cli
    }

    fn program(&self) -> &str {
        &self.program
    }

    fn version_args(&self) -> Vec<String> {
        self.version_args
            .clone()
            .unwrap_or_else(|| vec![DEFAULT_VERSION_FLAG.to_owned()])
    }

    fn command_line(&self, invocation: &Invocation<'_>) -> Result<Vec<String>, String> {
        let module = invocation
            .module
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let export = invocation.export.unwrap_or_default();
        let mut line = Vec::new();
        for item in &self.template {
            if item == ARGS_PLACEHOLDER {
                line.extend(invocation.args.iter().cloned());
            } else {
                line.push(
                    item.replace(MODULE_PLACEHOLDER, &module)
                        .replace(EXPORT_PLACEHOLDER, export),
                );
            }
        }
        Ok(line)
    }
}

/// Expands `{module}`, `{output}` and `{addr}` in a command template.
pub fn expand_template(template: &[String], module: &str, output: &str, addr: &str) -> Vec<String> {
    template
        .iter()
        .map(|item| {
            item.replace(MODULE_PLACEHOLDER, module)
                .replace(OUTPUT_PLACEHOLDER, output)
                .replace(ADDR_PLACEHOLDER, addr)
                .replace(EXPORT_PLACEHOLDER, "")
        })
        .collect()
}

/// Arguments that start an HTTP server for this runtime, or why it cannot serve.
pub fn serve_command_line(
    config: &RuntimeConfig,
    module: &Path,
    addr: &str,
) -> Result<Vec<String>, String> {
    let module = module.display().to_string();
    if !config.serve_args.is_empty() {
        return Ok(expand_template(&config.serve_args, &module, "", addr));
    }
    match config.kind {
        crate::config::RuntimeKind::Wasmtime => {
            let mut line = vec!["serve".to_owned()];
            line.extend(config.args.iter().cloned());
            line.extend(["--addr".to_owned(), addr.to_owned(), module]);
            Ok(line)
        }
        other => Err(format!(
            "runtime kind `{}` has no HTTP serve command (needs WASI, step 5)",
            other.as_str()
        )),
    }
}

/// Builds the adapter for a configured runtime. A `binary` that looks like a path is resolved
/// against `base_dir`.
pub fn build(config: &RuntimeConfig, base_dir: &Path) -> Box<dyn Runtime> {
    let resolve = |program: &str| {
        if is_relative_path_spec(program) {
            base_dir.join(program).display().to_string()
        } else {
            program.to_owned()
        }
    };
    match config.kind {
        RuntimeKind::Cli => {
            let mut parts = config.command.iter();
            let first = parts.next().cloned().unwrap_or_default();
            let program = resolve(config.binary.as_deref().unwrap_or(&first));
            Box::new(CliRuntime {
                name: config.name.clone(),
                program,
                template: config.args.iter().chain(parts).cloned().collect(),
                version_args: config.version_args.clone(),
            })
        }
        kind => Box::new(WasmRuntime {
            name: config.name.clone(),
            kind,
            program: resolve(
                config
                    .binary
                    .as_deref()
                    .or(kind.default_binary())
                    .unwrap_or_default(),
            ),
            extra_args: config.args.clone(),
            version_args: config.version_args.clone(),
        }),
    }
}

/// Well-known Unix bindir prefixes. On Windows a missing path under one of these is
/// looked up as the file name on `PATH`, so a suite that names `/bin/sh` still runs
/// when Git for Windows (or another port) is installed.
#[cfg(windows)]
const UNIX_BIN_PREFIXES: &[&str] = &["/bin/", "/usr/bin/", "/usr/local/bin/"];

/// True when `spec` names a path (absolute, rooted, or with a separator), not a bare
/// `PATH` name. Suite files use `/` on every OS, so a forward slash counts as a
/// separator on Windows too.
pub fn is_path_spec(spec: &str) -> bool {
    let path = Path::new(spec);
    path.is_absolute() || path.has_root() || spec.contains('/') || spec.contains('\\')
}

/// A relative path in a suite, to be resolved against the suite directory.
pub(crate) fn is_relative_path_spec(spec: &str) -> bool {
    is_path_spec(spec) && !Path::new(spec).is_absolute() && !Path::new(spec).has_root()
}

/// Resolves `program` to a path that `Command::new` can spawn. When the path is missing,
/// [`find_executable`] is tried, including the Windows `/bin/sh` fallback.
pub fn resolve_program(program: &Path) -> PathBuf {
    find_executable_path(program).unwrap_or_else(|| program.to_path_buf())
}

fn find_executable_path(program: &Path) -> Option<PathBuf> {
    program.to_str().and_then(find_executable)
}

/// Finds `program`: a path is checked as is, a bare name is searched on `PATH`.
/// On Windows, a missing `/bin/sh` (or another well-known Unix bindir path) is looked
/// up on `PATH`, and bare names are tried with each `PATHEXT` suffix.
pub fn find_executable(program: &str) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    let candidate = Path::new(program);
    if is_path_spec(program) {
        if is_executable(candidate) {
            return Some(candidate.to_path_buf());
        }
        return unix_bin_fallback(program);
    }
    search_path(program)
}

#[cfg(windows)]
fn unix_bin_name(program: &str) -> Option<&str> {
    UNIX_BIN_PREFIXES
        .iter()
        .find_map(|prefix| program.strip_prefix(prefix))
        .filter(|name| !name.is_empty() && !name.contains('/') && !name.contains('\\'))
}

#[cfg(windows)]
fn unix_bin_fallback(program: &str) -> Option<PathBuf> {
    search_path(unix_bin_name(program)?)
}

#[cfg(not(windows))]
fn unix_bin_fallback(_program: &str) -> Option<PathBuf> {
    None
}

fn search_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        path_candidates(&dir, program)
            .into_iter()
            .find(|full| is_executable(full))
    })
}

fn path_candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    #[cfg(not(windows))]
    {
        vec![dir.join(program)]
    }
    #[cfg(windows)]
    {
        let mut out = vec![dir.join(program)];
        if Path::new(program).extension().is_none() {
            for ext in pathext() {
                let mut name = String::from(program);
                name.push_str(&ext);
                out.push(dir.join(name));
            }
        }
        out
    }
}

#[cfg(windows)]
fn pathext() -> Vec<String> {
    std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_owned())
        .split(';')
        .map(|ext| ext.trim().to_owned())
        .filter(|ext| !ext.is_empty())
        .collect()
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        /// Any of the user, group or other execute bits.
        const EXECUTE_BITS: u32 = 0o111;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & EXECUTE_BITS != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::builtin_runtimes;

    fn invocation<'a>(module: &'a Path, args: &'a [String]) -> Invocation<'a> {
        Invocation {
            module: Some(module),
            export: Some("fib"),
            args,
        }
    }

    fn line_for(kind: RuntimeKind) -> Vec<String> {
        let config = builtin_runtimes()
            .into_iter()
            .find(|runtime| runtime.kind == kind)
            .unwrap();
        let args = ["20".to_owned()];
        build(&config, Path::new("."))
            .command_line(&invocation(Path::new("fib.wasm"), &args))
            .unwrap()
    }

    #[test]
    fn each_wasm_runtime_gets_its_own_cli_shape() {
        assert_eq!(
            line_for(RuntimeKind::Wasmtime),
            ["run", "--invoke", "fib", "fib.wasm", "20"]
        );
        assert_eq!(
            line_for(RuntimeKind::Wasmer),
            ["run", "--invoke", "fib", "fib.wasm", "20"]
        );
        assert_eq!(
            line_for(RuntimeKind::Wasm3),
            ["--func", "fib", "fib.wasm", "20"]
        );
        assert_eq!(
            line_for(RuntimeKind::Wasmedge),
            ["--reactor", "fib.wasm", "fib", "20"]
        );
        assert_eq!(line_for(RuntimeKind::Kwa), ["run", "fib.wasm", "fib", "20"]);
    }

    #[test]
    fn kwa_has_no_version_probe_and_others_use_the_version_flag() {
        let runtimes = builtin_runtimes();
        for config in &runtimes {
            let adapter = build(config, Path::new("."));
            if config.kind == RuntimeKind::Kwa {
                assert!(adapter.version_args().is_empty());
            } else {
                assert_eq!(adapter.version_args(), [DEFAULT_VERSION_FLAG]);
            }
        }
    }

    #[test]
    fn wasm_runtime_without_export_cannot_run() {
        let config = &builtin_runtimes()[0];
        let adapter = build(config, Path::new("."));
        let err = adapter
            .command_line(&Invocation {
                module: Some(Path::new("m.wasm")),
                export: None,
                args: &[],
            })
            .unwrap_err();
        assert!(err.contains("export"));
    }

    #[test]
    fn cli_template_expands_placeholders_and_splices_args() {
        let config = RuntimeConfig {
            name: "echo".into(),
            kind: RuntimeKind::Cli,
            binary: None,
            args: Vec::new(),
            command: vec![
                "echo".into(),
                "--module={module}".into(),
                "{export}".into(),
                ARGS_PLACEHOLDER.into(),
            ],
            version_args: None,
            size_path: None,
            group: None,
            status: crate::config::DeclaredStatus::Auto,
            reason: None,
            on_missing: crate::config::MissingStatus::Unavailable,
            precompile: None,
            serve_args: Vec::new(),
            require_target: None,
        };
        let adapter = build(&config, Path::new("."));
        assert_eq!(adapter.program(), "echo");
        let args = ["a".to_owned(), "b".to_owned()];
        let line = adapter
            .command_line(&invocation(Path::new("x.wasm"), &args))
            .unwrap();
        assert_eq!(line, ["--module=x.wasm", "fib", "a", "b"]);
    }

    #[test]
    fn relative_binary_path_is_resolved_against_the_suite_directory() {
        let config = RuntimeConfig {
            binary: Some("bin/kwa".into()),
            ..builtin_runtimes()[RuntimeKind::WASM.len() - 1].clone()
        };
        let adapter = build(&config, Path::new("/suites"));
        assert_eq!(
            Path::new(adapter.program()),
            Path::new("/suites").join("bin/kwa").as_path()
        );
    }

    #[test]
    fn find_executable_locates_sh_on_path_and_rejects_missing_names() {
        assert!(find_executable("sh").is_some());
        assert!(
            find_executable("/bin/sh").is_some(),
            "/bin/sh must resolve on Unix and, on Windows, via PATH"
        );
        assert!(find_executable("zbmk-definitely-missing-binary").is_none());
        assert!(find_executable("/nonexistent/sh").is_none());
        assert!(find_executable("").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn find_executable_uses_pathext_for_bare_names() {
        assert_eq!(unix_bin_name("/bin/sh"), Some("sh"));
        assert_eq!(unix_bin_name("/usr/bin/echo"), Some("echo"));
        assert_eq!(unix_bin_name("/usr/local/bin/bash"), Some("bash"));
        assert_eq!(unix_bin_name("/nonexistent/sh"), None);
        assert!(
            find_executable("cmd").is_some(),
            "cmd.exe must be found through PATHEXT"
        );
    }

    #[test]
    fn forward_slash_relative_paths_are_resolved_against_the_suite_directory() {
        assert!(is_relative_path_spec("bin/kwa"));
        assert!(!is_relative_path_spec("kwa"));
        assert!(!is_relative_path_spec("/bin/sh"));
    }

    #[test]
    fn wasmtime_extra_args_sit_after_run_and_before_invoke() {
        let mut config = builtin_runtimes()
            .into_iter()
            .find(|runtime| runtime.kind == RuntimeKind::Wasmtime)
            .unwrap();
        config.args = vec![
            "--allow-precompiled".into(),
            "--target".into(),
            "pulley64".into(),
        ];
        let args = ["20".to_owned()];
        let line = build(&config, Path::new("."))
            .command_line(&invocation(Path::new("fib.cwasm"), &args))
            .unwrap();
        assert_eq!(
            line,
            [
                "run",
                "--allow-precompiled",
                "--target",
                "pulley64",
                "--invoke",
                "fib",
                "fib.cwasm",
                "20"
            ]
        );
    }

    #[test]
    fn wasmtime_serve_line_uses_addr_and_extra_args() {
        let mut config = builtin_runtimes()
            .into_iter()
            .find(|runtime| runtime.kind == RuntimeKind::Wasmtime)
            .unwrap();
        config.args = vec!["--allow-precompiled".into()];
        let line = serve_command_line(&config, Path::new("hello.cwasm"), "127.0.0.1:8080").unwrap();
        assert_eq!(
            line,
            [
                "serve",
                "--allow-precompiled",
                "--addr",
                "127.0.0.1:8080",
                "hello.cwasm"
            ]
        );
    }

    #[test]
    fn kwa_has_no_default_serve_command() {
        let config = builtin_runtimes()
            .into_iter()
            .find(|runtime| runtime.kind == RuntimeKind::Kwa)
            .unwrap();
        let err =
            serve_command_line(&config, Path::new("hello.wasm"), "127.0.0.1:8080").unwrap_err();
        assert!(err.contains("WASI"), "{err}");
    }

    #[test]
    fn expand_template_fills_module_output_and_addr() {
        let line = expand_template(
            &[
                "compile".into(),
                "-o".into(),
                "{output}".into(),
                "{module}".into(),
            ],
            "fib.wasm",
            "fib.cwasm",
            "",
        );
        assert_eq!(line, ["compile", "-o", "fib.cwasm", "fib.wasm"]);
    }
}
