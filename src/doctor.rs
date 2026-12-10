//! `doctor`: check the toolchains, the agent setup and the MCP server on this machine, and say
//! the command that fixes each problem.
//!
//! Language runtimes are optional: each matters only for the languages being ported. Cargo, the
//! MCP server and the setup of every agent found on the machine are required.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::setup::{self, Agent, NAME, SKILL_FILES};
use crate::walk::Canonical;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Missing,
    Outdated,
    /// Something named rust-anything is there, but it is not ours.
    Foreign,
    /// It runs, but its version could not be read, so nothing says it is new enough. Not a pass:
    /// a required check in this state fails `doctor` as `outdated` would.
    Unknown,
    Warn,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Missing => "missing",
            Status::Outdated => "outdated",
            Status::Foreign => "foreign",
            Status::Unknown => "unknown",
            Status::Warn => "warn",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub status: Status,
    /// A problem here makes `doctor` exit 1; optional checks only matter for some languages.
    pub required: bool,
    pub detail: String,
    pub fix: Option<String>,
}

#[derive(Debug)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    /// Whether every required check passed.
    pub fn ok(&self) -> bool {
        self.checks
            .iter()
            .all(|c| !c.required || c.status == Status::Ok)
    }

    /// The required checks that did not pass, in report order.
    pub fn missing_required(&self) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|c| c.required && c.status != Status::Ok)
            .map(|c| c.name.as_str())
            .collect()
    }
}

/// `doctor --json`: the verdict the exit code follows (`ok`), then every check.
impl Serialize for Report {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("Report", 2)?;
        s.serialize_field("ok", &self.ok())?;
        s.serialize_field("checks", &self.checks)?;
        s.end()
    }
}

/// A version as `major.minor.patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The first `N[.N[.N]]` in a version banner (`v24.1.0`, `go version go1.22.3 ...`,
/// `openjdk version "21.0.2"`, `ruby 2.6.10p210`).
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.find("Swift version ").map_or(text, |i| &text[i..]);
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let mut parts = text[start..]
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?
        .split('.')
        .map(|p| p.parse::<u32>().ok());
    let major = parts.next()??;
    let minor = parts.next().flatten().unwrap_or(0);
    let patch = parts.next().flatten().unwrap_or(0);
    Some(Version(major, minor, patch))
}

/// Java's version, reading the old `1.8.0` scheme as 8.
pub fn parse_java_version(text: &str) -> Option<Version> {
    parse_version(text).map(|v| match v {
        Version(1, minor, patch) => Version(minor, patch, 0),
        v => v,
    })
}

/// A runtime's status from whether it ran, its version and the oldest version that works. A
/// runtime with a minimum whose version could not be read is `Unknown`, not `Ok`: that it runs
/// does not say it is new enough.
pub fn grade(ran: bool, version: Option<Version>, minimum: Option<Version>) -> Status {
    match (ran, version, minimum) {
        (false, _, _) => Status::Missing,
        (true, Some(v), Some(min)) if v < min => Status::Outdated,
        (true, None, Some(_)) => Status::Unknown,
        _ => Status::Ok,
    }
}

/// The state of something `setup` installs: an MCP entry or the skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Missing,
    Current,
    Outdated,
    Foreign,
}

impl From<Install> for Status {
    fn from(i: Install) -> Status {
        match i {
            Install::Missing => Status::Missing,
            Install::Current => Status::Ok,
            Install::Outdated => Status::Outdated,
            Install::Foreign => Status::Foreign,
        }
    }
}

/// An agent's `rust-anything` MCP server entry, as read from its settings.
#[derive(Debug, Default)]
pub struct Entry {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: bool,
    /// OpenCode keeps a configured server out of the way with `disabled`; never set elsewhere.
    pub disabled: bool,
}

/// Ours and current when it runs `<exe> mcp`; outdated when it runs `mcp` on another binary.
pub fn entry_state(entry: Option<&Entry>, exe: &Path) -> Install {
    let Some(entry) = entry else {
        return Install::Missing;
    };
    let Some(command) = entry.command.as_deref() else {
        return Install::Foreign;
    };
    if entry.url {
        return Install::Foreign;
    }
    let npx = match entry.args.as_slice() {
        [y, package, mcp] if y == "-y" && mcp == "mcp" && command == "npx" => Some(package),
        [c, n, y, package, mcp]
            if c == "/c" && n == "npx" && y == "-y" && mcp == "mcp" && command == "cmd" =>
        {
            Some(package)
        }
        _ => None,
    };
    if let Some(package) = npx {
        if package != NAME && !package.starts_with(&format!("{NAME}@")) {
            return Install::Foreign;
        }
        let wanted = crate::setup::launcher(exe);
        return if !entry.disabled && wanted.command == command && wanted.args == entry.args {
            Install::Current
        } else {
            Install::Outdated
        };
    }
    if entry.args != ["mcp"] {
        return Install::Foreign;
    }
    if entry.disabled {
        return Install::Outdated;
    }
    let path = Path::new(command);
    if path == exe || path.canonical().is_ok_and(|p| p == exe) {
        Install::Current
    } else {
        Install::Outdated
    }
}

/// The installed skill files, in `SKILL_FILES` order, against the embedded copies.
pub fn skill_state(installed: &[Option<String>]) -> Install {
    let Some(main) = installed.first().and_then(Option::as_deref) else {
        return if installed.iter().all(Option::is_none) {
            Install::Missing
        } else {
            Install::Outdated
        };
    };
    if installed
        .iter()
        .zip(SKILL_FILES)
        .all(|(have, (_, want))| have.as_deref() == Some(*want))
    {
        Install::Current
    } else if main
        .lines()
        .take_while(|l| !l.is_empty())
        .any(|l| l.trim() == format!("name: {NAME}"))
    {
        Install::Outdated
    } else {
        Install::Foreign
    }
}

pub fn run() -> Report {
    let exe = std::env::current_exe()
        .and_then(|p| p.canonical())
        .unwrap_or_else(|_| PathBuf::from(NAME));
    let mut checks: Vec<Check> = std::thread::scope(|s| {
        let probes: Vec<_> = RUNTIMES.iter().map(|r| s.spawn(|| runtime(r))).collect();
        let wasm = s.spawn(wasm_target);
        let ndk = s.spawn(android_ndk);
        let android_targets = s.spawn(android_targets);
        let adb = s.spawn(android_adb);
        let build_tools = s.spawn(android_build_tools);
        let mcp = s.spawn(|| mcp_self_test(&exe));
        let sandbox = s.spawn(sandbox);
        let project = s.spawn(|| {
            let dir = std::env::current_dir().ok()?;
            node_project_check(&dir, probe("node", &["--version"]).as_deref())
        });
        let environment = s.spawn(|| environment_check(|name| std::env::var(name).ok(), is_root()));
        let mut checks: Vec<Check> = probes
            .into_iter()
            .map(|p| p.join().expect("a runtime probe panicked"))
            .collect();
        checks.push(wasm.join().expect("the wasm probe panicked"));
        checks.push(ndk.join().expect("the NDK probe panicked"));
        checks.push(
            android_targets
                .join()
                .expect("the Android targets probe panicked"),
        );
        checks.push(adb.join().expect("the adb probe panicked"));
        checks.push(build_tools.join().expect("the build-tools probe panicked"));
        checks.push(mcp.join().expect("the MCP self-test panicked"));
        checks.push(path_check(&exe, std::env::var_os("PATH"), Platform::HERE));
        checks.extend(sandbox.join().expect("the sandbox probe panicked"));
        checks.extend(project.join().expect("the project's Node check panicked"));
        checks.push(environment.join().expect("the environment check panicked"));
        checks
    });
    checks.extend(agents(&exe));
    Report { checks }
}

/// The command `doctor` gives on this platform to install or update a runtime, by its name.
pub(crate) fn install_command(name: &str) -> Option<String> {
    let r = RUNTIMES.iter().find(|r| r.name == name)?;
    runtime_fix(r, Status::Outdated, Platform::HERE)
}

/// The command `doctor` gives on this platform when a runtime is missing, matched by its name or
/// executable (`program`).
pub(crate) fn missing_command(program: &str) -> Option<String> {
    let lookup = program.strip_suffix(".exe").unwrap_or(program);
    let r = RUNTIMES.iter().find(|r| {
        r.program == program
            || r.program == lookup
            || r.name == lookup
            || (lookup == "python" && r.name == "python3")
    })?;
    runtime_fix(r, Status::Missing, Platform::HERE)
}

/// The oldest version of a runtime that `doctor` accepts, by its name.
pub(crate) fn minimum(name: &str) -> Option<Version> {
    RUNTIMES.iter().find(|r| r.name == name)?.minimum
}

struct Runtime {
    name: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    minimum: Option<Version>,
    required: bool,
    java: bool,
    /// Fix commands: macOS, Windows, elsewhere.
    fix: [&'static str; 3],
}

/// The C++ Build Tools, which Rust links with on Windows. Without `--add`, winget installs them
/// with no workload: no compiler, linker or Windows SDK. The workload's recommended tools build for
/// x64 and x86, so a build for Windows on ARM (npm has no binary for it) adds the ARM64 tools.
const BUILD_TOOLS: &str = if cfg!(all(windows, target_arch = "aarch64")) {
    BUILD_TOOLS_ARM64
} else {
    BUILD_TOOLS_X64
};
const BUILD_TOOLS_X64: &str = "winget install Microsoft.VisualStudio.2022.BuildTools --override \"--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended\"";
const BUILD_TOOLS_ARM64: &str = "winget install Microsoft.VisualStudio.2022.BuildTools --override \"--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --add Microsoft.VisualStudio.Component.VC.Tools.ARM64\"";
/// winget adds nothing to Build Tools that are already installed: an upgrade cannot add a workload.
const BUILD_TOOLS_INSTALLED: &str = "(Build Tools already installed: add \"Desktop development with C++\" in Visual Studio Installer)";

/// `java` and `javac`: openjdk@21 is keg-only, so Homebrew links neither into its `bin`.
const BREW_JDK: &str =
    "brew install openjdk@21 && export PATH=\"$(brew --prefix openjdk@21)/bin:$PATH\"";

const RUNTIMES: &[Runtime] = &[
    Runtime {
        name: "cargo",
        program: "cargo",
        args: &["--version"],
        minimum: Some(Version(1, 97, 0)),
        required: true,
        java: false,
        fix: [
            "rustup update stable",
            "rustup update stable",
            "rustup update stable",
        ],
    },
    Runtime {
        name: "node",
        program: "node",
        args: &["--version"],
        minimum: Some(Version(22, 6, 0)),
        required: false,
        java: false,
        fix: [
            "brew install node@24 && export PATH=\"$(brew --prefix node@24)/bin:$PATH\"",
            "winget install OpenJS.NodeJS",
            "fnm install 24 && fnm default 24",
        ],
    },
    Runtime {
        name: "python3",
        program: if cfg!(windows) { "python" } else { "python3" },
        args: &["--version"],
        minimum: Some(Version(3, 9, 0)),
        required: false,
        java: false,
        fix: [
            "brew install python@3.13 && export PATH=\"$(brew --prefix python@3.13)/libexec/bin:$PATH\"",
            "winget install Python.Python.3.13",
            "sudo apt install python3",
        ],
    },
    Runtime {
        name: "cc",
        program: "cc",
        args: &["--version"],
        minimum: None,
        required: false,
        java: false,
        fix: [
            "xcode-select --install",
            BUILD_TOOLS,
            "sudo apt install build-essential",
        ],
    },
    Runtime {
        name: "go",
        program: "go",
        args: &["version"],
        minimum: Some(Version(1, 22, 0)),
        required: false,
        java: false,
        fix: [
            "brew install go",
            "winget install GoLang.Go",
            "install Go 1.22+ from https://go.dev/dl",
        ],
    },
    Runtime {
        name: "ruby",
        program: "ruby",
        args: &["--version"],
        minimum: Some(Version(3, 0, 0)),
        required: false,
        java: false,
        fix: [
            "brew install ruby && export PATH=\"$(brew --prefix ruby)/bin:$PATH\"",
            "winget install RubyInstallerTeam.RubyWithDevKit.3.4",
            "sudo apt install ruby-full",
        ],
    },
    Runtime {
        name: "java",
        program: "java",
        args: &["-version"],
        minimum: Some(Version(17, 0, 0)),
        required: false,
        java: true,
        fix: [
            BREW_JDK,
            "winget install EclipseAdoptium.Temurin.21.JDK",
            "sudo apt install openjdk-21-jdk",
        ],
    },
    Runtime {
        name: "javac",
        program: "javac",
        args: &["-version"],
        minimum: Some(Version(17, 0, 0)),
        required: false,
        java: true,
        fix: [
            BREW_JDK,
            "winget install EclipseAdoptium.Temurin.21.JDK",
            "sudo apt install openjdk-21-jdk",
        ],
    },
    Runtime {
        name: "kotlinc",
        program: "kotlinc",
        args: &["-version"],
        minimum: None,
        required: false,
        java: false,
        fix: [
            "brew install kotlin",
            "winget install JetBrains.Kotlin",
            "sdk install kotlin",
        ],
    },
    Runtime {
        name: "php",
        program: "php",
        args: &["--version"],
        minimum: Some(Version(8, 0, 0)),
        required: false,
        java: false,
        fix: [
            "brew install php",
            "winget install PHP.PHP.8.4",
            "sudo apt install php-cli",
        ],
    },
    Runtime {
        name: "dotnet",
        program: "dotnet",
        args: &["--version"],
        minimum: None,
        required: false,
        java: false,
        fix: [
            "brew install --cask dotnet-sdk",
            "winget install Microsoft.DotNet.SDK.8",
            "install the .NET SDK from https://dotnet.microsoft.com/download",
        ],
    },
    Runtime {
        name: "pwsh",
        program: "pwsh",
        args: &["-NoProfile", "-NonInteractive", "-Version"],
        minimum: Some(Version(7, 4, 0)),
        required: false,
        java: false,
        fix: [
            "brew install powershell",
            "winget install Microsoft.PowerShell",
            "install PowerShell 7.4+ from https://aka.ms/install-powershell",
        ],
    },
    Runtime {
        name: "swiftc",
        program: "swiftc",
        args: &["--version"],
        minimum: Some(Version(5, 9, 0)),
        required: false,
        java: false,
        fix: [
            "xcode-select --install",
            "winget install Swift.Toolchain",
            "install Swift 5.9+ from https://www.swift.org/install",
        ],
    },
    Runtime {
        name: "wasm-bindgen",
        program: "wasm-bindgen",
        args: &["--version"],
        minimum: None,
        required: false,
        java: false,
        fix: [
            "cargo install wasm-bindgen-cli --version <the crate's wasm-bindgen version> --locked",
            "cargo install wasm-bindgen-cli --version <the crate's wasm-bindgen version> --locked",
            "cargo install wasm-bindgen-cli --version <the crate's wasm-bindgen version> --locked",
        ],
    },
];

/// Where a fix runs: [`Runtime::fix`] has one command for each, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    MacOs,
    Windows,
    Other,
}

impl Platform {
    const HERE: Platform = if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Other
    };

    fn pick(self, fix: &[&'static str; 3]) -> &'static str {
        fix[self as usize]
    }
}

/// The commands that install or update `r` on `platform`, one per line, to run in order; `None`
/// when it is fine.
fn runtime_fix(r: &Runtime, status: Status, platform: Platform) -> Option<String> {
    let fix = match (status, r.name) {
        (Status::Ok, _) => return None,
        (Status::Outdated | Status::Unknown, "cargo") => "rustup update stable".to_string(),
        // rustup's script needs a Unix shell. winget runs `rustup-init -y`, which skips the Build
        // Tools with a warning, so they come first, on a line of their own: `cmd` does not split
        // commands at `;`.
        (Status::Missing, "cargo") if platform == Platform::Windows => {
            format!("{BUILD_TOOLS}\nwinget install Rustlang.Rustup")
        }
        (Status::Missing, "cargo") => {
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh".to_string()
        }
        _ => platform.pick(&r.fix).to_string(),
    };
    Some(if fix.starts_with(BUILD_TOOLS) {
        format!("{fix}\n{BUILD_TOOLS_INSTALLED}")
    } else {
        fix
    })
}

/// The program's banner (stdout, else stderr), or `None` when it did not run.
pub(crate) fn probe(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Option<String> {
    let out =
        crate::process::output(Command::new(program).args(args), crate::process::QUICK).ok()?;
    if !out.success() {
        return None;
    }
    let text = out.stdout_text();
    let text = if banner_line(&text).is_empty() {
        out.stderr_text()
    } else {
        text
    };
    Some(banner_line(&text).to_string())
}

/// The first line of a version banner that the program wrote itself. A JVM started with
/// `JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS` or `JDK_JAVA_OPTIONS` set prints `Picked up ...: <the
/// options>` first, and the options hold numbers (`-Dhttps.proxyHost=127.0.0.1`) that would be
/// read as its version.
pub(crate) fn banner_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !is_jvm_options_notice(line))
        .unwrap_or_default()
}

/// A line the JVM prints about the options it took from the environment, before anything else.
pub(crate) fn is_jvm_options_notice(line: &str) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("NOTE: ").unwrap_or(line);
    ["JAVA_TOOL_OPTIONS:", "_JAVA_OPTIONS:", "JDK_JAVA_OPTIONS:"]
        .iter()
        .any(|var| {
            line.strip_prefix("Picked up ")
                .is_some_and(|rest| rest.starts_with(var))
        })
}

fn which(program: &str) -> Option<PathBuf> {
    which_in(&std::env::var_os("PATH")?, program)
}

/// The first file named `program` in the `path` directories; on Unix it must be executable, as
/// a launcher would need.
fn which_in(path: &std::ffi::OsStr, program: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file() && is_executable(p))
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

/// Whether `rust-anything`, which the plugin's MCP config launches from PATH, is on PATH and is
/// this binary. Not required: the self-test above runs this very binary, which may sit outside
/// PATH.
fn path_check(exe: &Path, path: Option<std::ffi::OsString>, platform: Platform) -> Check {
    let program = format!("{NAME}{}", std::env::consts::EXE_SUFFIX);
    let (install, dirs) = match platform {
        Platform::Windows => (
            "scoop bucket add erkamyaman https://github.com/erkamyaman/scoop-bucket, then \
             scoop install erkamyaman/rust-anything  (or cargo install rust-anything; npm's \
             `.cmd` shim does not start from the plugin's MCP config)",
            "cargo's bin",
        ),
        _ => (
            "npm install -g rust-anything  (or cargo install rust-anything; in a cloud \
             environment, put it in the setup script)",
            "cargo's bin, npm's global bin",
        ),
    };
    let install = format!(
        "{install}. If it is installed, put its directory ({dirs}, or {}) on the PATH the plugin \
         runs with",
        exe.parent().map_or_else(|| quoted(exe), quoted)
    );
    let (status, detail, fix) = match path.and_then(|p| which_in(&p, &program)) {
        None => (
            Status::Missing,
            format!(
                "`{NAME}` is not on PATH, so an MCP config that starts `{NAME} mcp` by name (the \
                 Claude Code plugin's `plugin/.mcp.json`, a cloud session's) cannot start the server"
            ),
            Some(install),
        ),
        Some(found) if found.canonical().ok().as_deref() == Some(exe) => (
            Status::Ok,
            format!("`{NAME}` on PATH is this binary ({})", found.display()),
            None,
        ),
        Some(found) => (
            Status::Warn,
            format!(
                "`{NAME}` on PATH is {}, not this binary ({}): an MCP config that starts `{NAME} \
                 mcp` by name runs that one",
                found.display(),
                exe.display()
            ),
            Some(install),
        ),
    };
    Check {
        name: "mcp on PATH".into(),
        status,
        required: false,
        detail,
        fix,
    }
}

fn node_project_check(dir: &Path, node: Option<&str>) -> Option<Check> {
    let node = node?;
    let wanted = crate::node_engines::requirements(dir);
    if wanted.is_empty() {
        return None;
    }
    let named = |r: &crate::node_engines::Requirement| {
        format!("`{}` ({} in {})", r.spec, r.source, r.file.display())
    };
    let mut missed = Vec::new();
    let mut unread = Vec::new();
    let mut met = Vec::new();
    for r in &wanted {
        match crate::node_engines::satisfies(node, &r.spec) {
            Some(true) => met.push(named(r)),
            Some(false) => missed.push(named(r)),
            None => unread.push(named(r)),
        }
    }
    let (status, detail, fix) = if !missed.is_empty() {
        (
            Status::Warn,
            format!(
                "node {node}, the first on PATH and the one `record`, `diff`, `gate` and `bench` \
                 start, does not match {}",
                missed.join(", ")
            ),
            Some(
                "put a matching Node first on PATH (`nvm use`, `fnm use`, `mise use node@...`), \
                 then record again so the recording is made under it"
                    .to_string(),
            ),
        )
    } else if !unread.is_empty() {
        (
            Status::Unknown,
            format!("node {node}: could not read {}", unread.join(", ")),
            Some(format!(
                "check by hand that node {node} is the one the project asks for"
            )),
        )
    } else {
        (
            Status::Ok,
            format!("node {node} matches {}", met.join(", ")),
            None,
        )
    };
    Some(Check {
        name: "node for this project".into(),
        status,
        required: false,
        detail,
        fix,
    })
}

fn is_root() -> bool {
    cfg!(unix) && probe("id", &["-u"]).as_deref() == Some("0")
}

fn environment_check(var: impl Fn(&str) -> Option<String>, root: bool) -> Check {
    let mut traits = Vec::new();
    let mut fixes = Vec::new();
    if root {
        traits.push(
            "running as root: the tests that need a read-only file or folder skip".to_string(),
        );
        fixes.push("run the tests as a user other than root".to_string());
    }
    let java: Vec<&str> = ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"]
        .into_iter()
        .filter(|name| var(name).is_some())
        .collect();
    if !java.is_empty() {
        traits.push(format!(
            "{} set: the JVM prints `Picked up ...` and the Java CLI tests record it as the \
             program's stderr",
            java.join(", ")
        ));
        fixes.push(format!("unset {}", java.join(" ")));
    }
    if cfg!(all(unix, not(target_os = "macos"))) {
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .find_map(|name| var(name).filter(|v| !v.is_empty()));
        if locale.as_deref().is_none_or(|l| matches!(l, "C" | "POSIX")) {
            traits.push(format!(
                "the locale is {} (LC_ALL, LC_CTYPE and LANG): the JVM decodes arguments as \
                 ASCII and the Java CLI tests fail on non-ASCII text",
                locale.as_deref().unwrap_or("POSIX")
            ));
            fixes.push("export LANG=C.UTF-8".to_string());
        }
    }
    let (status, detail) = if traits.is_empty() {
        (
            Status::Ok,
            "nothing known to make rust-anything's own tests fail".to_string(),
        )
    } else {
        (Status::Warn, traits.join("; "))
    };
    Check {
        name: "test environment".into(),
        status,
        required: false,
        detail,
        fix: (!fixes.is_empty()).then(|| {
            format!(
                "only for rust-anything's own `cargo test`: {}",
                fixes.join("; ")
            )
        }),
    }
}

/// Whether `php -m` lists the `FFI` extension.
pub fn php_has_ffi(modules: &str) -> bool {
    modules
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("ffi"))
}

fn php_modules(program: &str) -> Option<String> {
    let out =
        crate::process::output(Command::new(program).arg("-m"), crate::process::QUICK).ok()?;
    out.success().then(|| out.stdout_text())
}

fn php_ffi_fix(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => {
            "brew install php  (or enable `extension=ffi` in the `php.ini` shown by `php --ini`)"
        }
        Platform::Windows => {
            "enable `extension=ffi` (and `extension_dir=\"ext\"`) in the `php.ini` shown by `php --ini`"
        }
        Platform::Other => {
            "enable `extension=ffi` in the `php.ini` shown by `php --ini` (or install `php-ffi`)"
        }
    }
}

fn runtime(r: &Runtime) -> Check {
    if r.name == "python3" {
        return python_runtime(r);
    }
    let banner = probe(r.program, r.args);
    let version = banner.as_deref().and_then(if r.java {
        parse_java_version
    } else {
        parse_version
    });
    let modules = (r.name == "php" && grade(banner.is_some(), version, r.minimum) == Status::Ok)
        .then(|| php_modules(r.program))
        .flatten();
    runtime_check(r, banner.as_deref(), modules.as_deref(), Platform::HERE)
}

fn python_runtime(r: &Runtime) -> Check {
    let program = match crate::harness_py::python() {
        Ok(program) => program,
        Err(err) => {
            let mut check = runtime_check(r, None, None, Platform::HERE);
            check.detail = format!("{err:#}");
            check.fix = Some(format!(
                "unset {} or set it to a working Python executable",
                crate::harness_py::PYTHON_ENV
            ));
            return check;
        }
    };
    let banner = probe(&program, r.args);
    let mut check = runtime_check(r, banner.as_deref(), None, Platform::HERE);
    if check.status != Status::Ok && std::env::var_os(crate::harness_py::PYTHON_ENV).is_some() {
        check.fix = Some(format!(
            "point {} at a newer Python executable, or unset it",
            crate::harness_py::PYTHON_ENV
        ));
    }
    let path = std::path::Path::new(&program);
    let resolved = (!path.is_absolute())
        .then(|| program.to_str().and_then(which))
        .flatten();
    let chosen = resolved.as_deref().unwrap_or(path).display().to_string();
    if check.detail.is_empty() {
        check.detail = chosen;
    } else {
        check.detail = format!("{} ({chosen})", check.detail);
    }
    check
}

fn runtime_check(
    r: &Runtime,
    banner: Option<&str>,
    php_modules: Option<&str>,
    platform: Platform,
) -> Check {
    let version = banner.and_then(if r.java {
        parse_java_version
    } else {
        parse_version
    });
    let mut status = grade(banner.is_some(), version, r.minimum);
    let mut detail = match (banner, r.minimum) {
        (None, _) => format!("`{}` not found or did not run", r.program),
        (Some(b), Some(min)) if status == Status::Outdated => {
            format!("{b}; rust-anything needs {}.{}+", min.0, min.1)
        }
        (Some(b), Some(min)) if status == Status::Unknown => format!(
            "`{} {}` printed {}, which holds no version: rust-anything needs {}.{}+ and could not \
             check it",
            r.program,
            r.args.join(" "),
            if b.is_empty() {
                "nothing".to_string()
            } else {
                format!("`{b}`")
            },
            min.0,
            min.1
        ),
        (Some(b), _) => b.to_string(),
    };
    if r.name == "node" && status == Status::Ok && version.is_some_and(|v| v.0 < 24) {
        detail.push_str("; works, but `profile` through `npx` or `npm run` may need Node 24");
    }
    if r.name == "ruby" && status == Status::Outdated {
        detail.push_str("; magnus/rb-sys extensions do not build on Ruby 2");
        if platform == Platform::MacOs && which("ruby").is_some_and(|p| p.starts_with("/usr/bin")) {
            detail.push_str(" (this is macOS's system Ruby)");
        }
    }
    let mut fix = runtime_fix(r, status, platform);
    if r.name == "php" && status == Status::Ok {
        match php_modules {
            Some(m) if php_has_ffi(m) => detail.push_str(" (FFI loaded)"),
            Some(_) => {
                status = Status::Missing;
                detail.push_str("; FFI extension not loaded");
                fix = Some(php_ffi_fix(platform).to_string());
            }
            None => {
                status = Status::Missing;
                detail.push_str("; could not check the FFI extension (`php -m` failed)");
                fix = Some(php_ffi_fix(platform).to_string());
            }
        }
    }
    Check {
        name: r.name.to_string(),
        status,
        required: r.required,
        detail,
        fix,
    }
}

fn wasm_target() -> Check {
    const TARGET: &str = "wasm32-unknown-unknown";
    let installed = crate::process::output(
        Command::new("rustup").args(["target", "list", "--installed"]),
        crate::process::QUICK,
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| o.stdout_text());
    let (status, detail) = match installed {
        None => (Status::Missing, "`rustup` not found or did not run".into()),
        Some(list) if list.lines().any(|l| l.trim() == TARGET) => {
            (Status::Ok, format!("{TARGET} installed"))
        }
        Some(_) => (Status::Missing, format!("{TARGET} not installed")),
    };
    Check {
        name: TARGET.into(),
        status,
        required: false,
        detail,
        fix: (status != Status::Ok).then(|| format!("rustup target add {TARGET}")),
    }
}

/// The Android NDK `build --profile android` links with.
fn android_ndk() -> Check {
    let (status, detail) = match crate::android::ndk_root(None) {
        Ok(path) => (Status::Ok, path.display().to_string()),
        Err(e) => (Status::Missing, format!("{e:#}")),
    };
    Check {
        name: "Android NDK".into(),
        status,
        required: false,
        detail,
        fix: (status != Status::Ok).then(|| {
            "sdkmanager \"ndk;28.0.13004108\"  (or set ANDROID_NDK_HOME to an installed NDK)"
                .to_string()
        }),
    }
}

/// `adb`, which `record`/`diff --profile android` use to reach a device.
fn android_adb() -> Check {
    let probe = probe("adb", &["version"]);
    let (status, detail) = match probe.as_deref() {
        Some(banner) => (
            Status::Ok,
            banner.lines().next().unwrap_or(banner).to_string(),
        ),
        None => (
            Status::Missing,
            "`adb` not found or did not run; recording and diffing on a device needs it".into(),
        ),
    };
    Check {
        name: "Android adb".into(),
        status,
        required: false,
        detail,
        fix: (status != Status::Ok).then(|| {
            // The package alone is not enough: its folder has to be on PATH, or the next probe
            // still cannot find `adb`.
            "sdkmanager \"platform-tools\"  (or install Android Studio's SDK tools), then put its \
             platform-tools folder on PATH"
                .to_string()
        }),
    }
}

/// bubblewrap (Linux) or sandbox-exec (macOS), which `record --sandbox` runs the original in;
/// no row elsewhere, where `--sandbox` is refused.
fn sandbox() -> Option<Check> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return None;
    }
    let installed = crate::process::sandbox_tool().is_ok();
    let (status, detail, fix) = match crate::process::sandbox_ready() {
        Ok(tool) => (
            Status::Ok,
            format!("{tool}; `record --sandbox` can run"),
            None,
        ),
        Err(why) if installed => (
            Status::Missing,
            why,
            Some(
                "let bubblewrap create user namespaces (on Ubuntu 24.04 and later, through an \
                 AppArmor profile for bwrap), or record without `--sandbox`"
                    .to_string(),
            ),
        ),
        Err(why) => (
            Status::Missing,
            why,
            Some(crate::process::SANDBOX_INSTALL.to_string()),
        ),
    };
    Some(Check {
        name: "sandbox".into(),
        status,
        required: false,
        detail,
        fix,
    })
}

/// The SDK's `d8` and `android.jar`, which on-device `record` dexes and compiles against.
fn android_build_tools() -> Check {
    build_tools_check(crate::android_device::sdk_tools())
}

fn build_tools_check(found: anyhow::Result<(PathBuf, PathBuf)>) -> Check {
    let (status, detail) = match &found {
        Ok((d8, jar)) => (
            Status::Ok,
            format!("{} and {}", d8.display(), jar.display()),
        ),
        Err(e) => (
            Status::Missing,
            format!("{e:#}; `record --profile android` on a device needs them"),
        ),
    };
    Check {
        name: "Android build-tools".into(),
        status,
        required: false,
        detail,
        fix: (status != Status::Ok)
            .then(|| "sdkmanager \"build-tools;35.0.0\" \"platforms;android-35\"".to_string()),
    }
}

/// The Rust targets `build --profile android` needs.
fn android_targets() -> Check {
    let wanted: Vec<&str> = crate::android::DEFAULT_ABIS
        .iter()
        .map(|a| a.triple())
        .collect();
    let installed = crate::process::output(
        Command::new("rustup").args(["target", "list", "--installed"]),
        crate::process::QUICK,
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| o.stdout_text());
    let (status, detail, fix) = match installed {
        None => (
            Status::Missing,
            "`rustup` not found or did not run".into(),
            "install Rust with rustup (https://rustup.rs) to add Android targets".to_string(),
        ),
        Some(list) => {
            let missing: Vec<&str> = wanted
                .iter()
                .copied()
                .filter(|t| !list.lines().any(|l| l.trim() == *t))
                .collect();
            if missing.is_empty() {
                (
                    Status::Ok,
                    format!("{} installed", wanted.join(", ")),
                    String::new(),
                )
            } else {
                (
                    Status::Missing,
                    format!("not installed: {}", missing.join(", ")),
                    format!("rustup target add {}", missing.join(" ")),
                )
            }
        }
    };
    Check {
        name: "Android Rust targets".into(),
        status,
        required: false,
        detail,
        fix: (status != Status::Ok).then_some(fix),
    }
}

/// Starts `<exe> mcp`, asks for `initialize` and `tools/list`, and expects both answers in 10 s.
fn mcp_self_test(exe: &Path) -> Check {
    let (status, detail) = match talk_to_mcp(exe, Duration::from_secs(10)) {
        Ok(tools) => (
            Status::Ok,
            format!("`{} mcp` answered with {tools} tools", exe.display()),
        ),
        Err(e) => (Status::Missing, format!("`{} mcp`: {e}", exe.display())),
    };
    Check {
        name: "mcp server".into(),
        status,
        required: true,
        detail,
        fix: (status != Status::Ok).then(|| {
            format!(
                "run `{} mcp` by hand and look at what it prints; reinstall with `cargo install rust-anything`",
                quoted(exe)
            )
        }),
    }
}

fn talk_to_mcp(exe: &Path, limit: Duration) -> Result<usize, String> {
    let mut child = Command::new(exe)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start: {e}"))?;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "rust-anything-doctor", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    ];
    if let Some(mut stdin) = child.stdin.take() {
        for r in &requests {
            let _ = writeln!(stdin, "{r}");
        }
    }
    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let deadline = Instant::now() + limit;
    let mut init = None;
    let mut list = None;
    let outcome = loop {
        if let (Some(_), Some(_)) = (&init, &list) {
            break Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                    break Err(format!("printed a line that is not JSON: {line}"));
                };
                match reply["id"].as_i64() {
                    Some(1) => init = Some(reply),
                    Some(2) => list = Some(reply),
                    _ => {}
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(format!("no answer within {}s", limit.as_secs()));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err("exited before answering".to_string());
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    outcome?;
    let init = init.unwrap_or_default();
    let list = list.unwrap_or_default();
    if !init["result"]["protocolVersion"].is_string() {
        return Err(format!("`initialize` gave no protocol version: {init}"));
    }
    match list["result"]["tools"].as_array() {
        Some(tools) if !tools.is_empty() => Ok(tools.len()),
        _ => Err(format!("`tools/list` listed no tools: {list}")),
    }
}

fn quoted(path: &Path) -> String {
    let text = path.display().to_string();
    if text.contains(' ') {
        format!("\"{text}\"")
    } else {
        text
    }
}

fn slug(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Cursor => "cursor",
        Agent::Gemini => "gemini",
        Agent::OpenCode => "opencode",
    }
}

fn agents(exe: &Path) -> Vec<Check> {
    let home = match setup::home() {
        Ok(h) => h,
        Err(e) => {
            return vec![Check {
                name: "agents".into(),
                status: Status::Missing,
                required: false,
                detail: format!("{e:#}"),
                fix: Some("set HOME".into()),
            }];
        }
    };
    let found: Vec<Agent> = Agent::ALL
        .into_iter()
        .filter(|a| a.present(&home))
        .collect();
    if found.is_empty() {
        return vec![Check {
            name: "agents".into(),
            status: Status::Missing,
            required: false,
            detail: "no coding agent found (Claude Code, Codex, Cursor, Gemini CLI, OpenCode); the CLI works without one".into(),
            fix: Some(format!("{} setup --agent claude", quoted(exe))),
        }];
    }
    let setup_fix = |agent: Agent| format!("{} setup --agent {}", quoted(exe), slug(agent));
    let mut checks = Vec::new();
    for agent in found {
        let config = agent.config(&home);
        let (state, detail) = match read_entry(agent, &config) {
            Err(e) => (Install::Foreign, e),
            Ok(entry) => {
                let state = entry_state(entry.as_ref(), exe);
                let detail = match (state, &entry) {
                    (Install::Missing, _) => format!("no `{NAME}` server in {}", config.display()),
                    (_, Some(Entry { disabled: true, .. })) => {
                        format!("`{NAME}` in {} is disabled", config.display())
                    }
                    (
                        _,
                        Some(Entry {
                            command: Some(c), ..
                        }),
                    ) => {
                        format!("{} runs `{c}`", config.display())
                    }
                    _ => format!(
                        "`{NAME}` in {} is not `{} mcp`",
                        config.display(),
                        exe.display()
                    ),
                };
                (state, detail)
            }
        };
        checks.push(Check {
            name: format!("{} mcp", agent.name()),
            status: state.into(),
            required: true,
            detail,
            fix: match state {
                Install::Current => None,
                Install::Missing | Install::Outdated => Some(setup_fix(agent)),
                Install::Foreign => Some(format!(
                    "fix or remove the `{NAME}` entry in {}, then run `{}`",
                    config.display(),
                    setup_fix(agent)
                )),
            },
        });
        if let Some(dir) = agent.skill_dir(&home) {
            let installed: Vec<Option<String>> = SKILL_FILES
                .iter()
                .map(|(name, _)| std::fs::read_to_string(dir.join(name)).ok())
                .collect();
            let state = skill_state(&installed);
            let skill_md = dir.join("SKILL.md");
            checks.push(Check {
                name: format!("{} skill", agent.name()),
                status: state.into(),
                required: true,
                detail: match state {
                    Install::Missing => format!("{} not installed", skill_md.display()),
                    Install::Current => format!("{} matches this version", skill_md.display()),
                    Install::Outdated => {
                        format!("{} is from another version", skill_md.display())
                    }
                    Install::Foreign => {
                        format!("{} is not rust-anything's skill", skill_md.display())
                    }
                },
                fix: match state {
                    Install::Current => None,
                    Install::Missing | Install::Outdated => Some(setup_fix(agent)),
                    Install::Foreign => Some(format!(
                        "move {} aside, then run `{}`",
                        dir.display(),
                        setup_fix(agent)
                    )),
                },
            });
        }
    }
    checks
}

/// The agent's `rust-anything` entry; `Err` when the settings file cannot be read as settings.
fn read_entry(agent: Agent, path: &Path) -> Result<Option<Entry>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    if agent == Agent::Codex {
        let doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|_| format!("{} is not valid TOML", path.display()))?;
        let Some(server) = doc
            .get("mcp_servers")
            .and_then(|s| s.get(NAME))
            .and_then(toml_edit::Item::as_table_like)
        else {
            return Ok(None);
        };
        return Ok(Some(Entry {
            command: server
                .get("command")
                .and_then(|c| c.as_str())
                .map(String::from),
            args: server
                .get("args")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            url: server.get("url").is_some(),
            disabled: false,
        }));
    }
    if agent == Agent::OpenCode {
        let doc: Value = serde_json::from_str(&text)
            .map_err(|_| format!("{} is not valid JSON", path.display()))?;
        // Current OpenCode keeps servers under `mcp.servers`; older files list them in `mcp`.
        let mcp = &doc["mcp"];
        let servers = if mcp.get("servers").is_some() {
            &mcp["servers"]
        } else {
            mcp
        };
        let Some(server) = servers.get(NAME) else {
            return Ok(None);
        };
        // OpenCode's local server takes the whole argv in `command`.
        let mut argv = server["command"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)));
        return Ok(Some(Entry {
            command: argv.as_mut().and_then(|a| a.next()),
            args: argv.into_iter().flatten().collect(),
            url: server.get("url").is_some(),
            disabled: server["disabled"].as_bool() == Some(true),
        }));
    }
    let doc: Value =
        serde_json::from_str(&text).map_err(|_| format!("{} is not valid JSON", path.display()))?;
    let Some(server) = doc["mcpServers"].get(NAME) else {
        return Ok(None);
    };
    Ok(Some(Entry {
        command: server["command"].as_str().map(String::from),
        args: server["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        url: server.get("url").is_some(),
        disabled: false,
    }))
}

/// The report for people: one line per check, the fix under each problem.
pub fn text(r: &Report) -> String {
    let mut out = String::new();
    let width = r.checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for c in &r.checks {
        let optional = if c.required || c.status == Status::Ok {
            ""
        } else {
            " (optional)"
        };
        out.push_str(&format!(
            "{:<9} {:<width$}  {}{optional}\n",
            c.status.label(),
            c.name,
            c.detail
        ));
        if let Some(fix) = &c.fix {
            // Further lines of a fix line up under the first.
            for (i, line) in fix.lines().enumerate() {
                let label = if i == 0 { "fix:" } else { "" };
                out.push_str(&format!("{:<9} {:<width$}  {label:<4} {line}\n", "", ""));
            }
        }
    }
    if r.ok() {
        out.push_str("\nEverything required is in place. Language runtimes and wasm are optional: each matters only for the languages you port.\n");
    } else {
        // A required check that is `outdated`, `foreign` or `unknown` is not missing: the row
        // above says which it is, and the verdict has to read as true for every status.
        out.push_str(&format!(
            "\nSomething required is not in place: {}. Run the fix commands above.\n",
            r.missing_required().join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ra-doctor-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonical().unwrap()
    }

    #[test]
    fn doctor_says_when_the_mcp_binary_is_not_on_path() {
        let dir = scratch("path");
        let (ours, other) = (dir.join("ours"), dir.join("other"));
        std::fs::create_dir_all(&ours).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let program = format!("{NAME}{}", std::env::consts::EXE_SUFFIX);
        for dir in [&ours, &other] {
            std::fs::write(dir.join(&program), "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    dir.join(&program),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
        }
        let exe = ours.join(&program);
        let path = |dirs: &[&Path]| Some(std::env::join_paths(dirs).unwrap());
        let missing = path_check(&exe, path(&[&dir]), Platform::Other);
        assert_eq!(missing.status, Status::Missing, "{missing:?}");
        assert!(!missing.required);
        assert!(missing.detail.contains("is not on PATH"), "{missing:?}");
        assert!(
            missing.fix.as_deref().unwrap().contains("cargo install"),
            "{missing:?}"
        );
        assert_eq!(
            path_check(&exe, None, Platform::Other).status,
            Status::Missing
        );
        let found = path_check(&exe, path(&[&dir, &ours]), Platform::Other);
        assert_eq!(found.status, Status::Ok, "{found:?}");
        assert!(found.fix.is_none());
        let shadowed = path_check(&exe, path(&[&other, &ours]), Platform::Other);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(shadowed.status, Status::Warn, "{shadowed:?}");
        assert!(shadowed.detail.contains("not this binary"), "{shadowed:?}");
    }

    #[test]
    fn doctor_warns_when_node_does_not_match_what_the_project_asks_for() {
        let dir = scratch("engines");
        std::fs::write(
            dir.join("package.json"),
            r#"{"engines": {"node": ">= 24.16.0"}}"#,
        )
        .unwrap();
        let sub = dir.join("rust").join("unit");
        std::fs::create_dir_all(&sub).unwrap();
        let old = node_project_check(&sub, Some("v22.23.5")).expect("a check");
        assert_eq!(old.status, Status::Warn, "{old:?}");
        assert!(!old.required);
        assert!(
            old.detail.contains("node v22.23.5")
                && old.detail.contains("`>= 24.16.0` (engines.node in"),
            "{old:?}"
        );
        assert!(old.fix.is_some());
        let new = node_project_check(&sub, Some("v24.16.0")).expect("a check");
        assert_eq!(new.status, Status::Ok, "{new:?}");
        assert!(node_project_check(&sub, None).is_none());
        std::fs::write(dir.join(".nvmrc"), "lts/iron\n").unwrap();
        let alias = node_project_check(&sub, Some("v24.16.0")).expect("a check");
        assert_eq!(alias.status, Status::Unknown, "{alias:?}");
        std::fs::write(dir.join(".nvmrc"), "22\n").unwrap();
        let both = node_project_check(&sub, Some("v24.16.0")).expect("a check");
        assert_eq!(both.status, Status::Warn, "{both:?}");
        assert!(both.detail.contains("`22` (.nvmrc in"), "{both:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn doctor_lists_environment_traits_that_make_the_tests_fail() {
        let clean = |name: &str| (name == "LANG").then(|| "C.UTF-8".to_string());
        let ok = environment_check(clean, false);
        assert_eq!(ok.status, Status::Ok, "{ok:?}");
        assert!(ok.fix.is_none());
        let root = environment_check(clean, true);
        assert_eq!(root.status, Status::Warn, "{root:?}");
        assert!(root.detail.contains("running as root"), "{root:?}");
        let java = environment_check(
            |name: &str| match name {
                "LANG" => Some("C.UTF-8".into()),
                "JAVA_TOOL_OPTIONS" | "_JAVA_OPTIONS" => Some("-Dx=1".into()),
                _ => None,
            },
            false,
        );
        assert_eq!(java.status, Status::Warn, "{java:?}");
        assert!(
            java.detail
                .starts_with("JAVA_TOOL_OPTIONS, _JAVA_OPTIONS set"),
            "{java:?}"
        );
        assert!(
            java.fix
                .as_deref()
                .unwrap()
                .contains("unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS"),
            "{java:?}"
        );
        let posix = environment_check(|name: &str| (name == "LANG").then(|| "C".into()), false);
        if cfg!(all(unix, not(target_os = "macos"))) {
            assert_eq!(posix.status, Status::Warn, "{posix:?}");
            assert!(posix.detail.contains("the locale is C"), "{posix:?}");
            let unset = environment_check(|_: &str| None, false);
            assert!(unset.detail.contains("the locale is POSIX"), "{unset:?}");
        } else {
            assert_eq!(posix.status, Status::Ok, "{posix:?}");
        }
    }

    #[test]
    fn install_command_is_doctor_fix_for_a_runtime() {
        let ruby = RUNTIMES.iter().find(|r| r.name == "ruby").unwrap();
        assert_eq!(
            install_command("ruby"),
            runtime_fix(ruby, Status::Outdated, Platform::HERE)
        );
        assert!(install_command("cobol").is_none());
        assert_eq!(minimum("ruby"), ruby.minimum);
        assert!(minimum("cobol").is_none());

        let cargo = RUNTIMES.iter().find(|r| r.name == "cargo").unwrap();
        assert_eq!(
            missing_command("cargo"),
            runtime_fix(cargo, Status::Missing, Platform::HERE)
        );
        assert_ne!(
            missing_command("cargo").as_deref(),
            Some("rustup update stable")
        );
        assert!(missing_command("cobol").is_none());
    }

    #[test]
    fn macos_fixes_for_versioned_formulas_put_the_command_on_path() {
        let fix = |name: &str| RUNTIMES.iter().find(|r| r.name == name).unwrap().fix[0];
        // node@24 and openjdk@21 are keg-only, python@3.13 links only `python3.13`: installing
        // them leaves the command doctor looks for missing, unless the fix also exports PATH.
        for (name, formula, bin) in [
            ("node", "node@24", "/bin"),
            ("python3", "python@3.13", "/libexec/bin"),
            ("java", "openjdk@21", "/bin"),
            ("javac", "openjdk@21", "/bin"),
        ] {
            let command = fix(name);
            assert!(
                command.starts_with(&format!("brew install {formula} && export PATH=")),
                "{name}: {command}"
            );
            assert!(
                command.contains(&format!("$(brew --prefix {formula}){bin}:$PATH")),
                "{name}: {command}"
            );
        }
        assert_eq!(fix("java"), fix("javac"));
        // Unversioned formulas are linked by Homebrew and need no export.
        assert_eq!(fix("go"), "brew install go");
    }

    #[test]
    fn versions_are_read_from_every_banner() {
        let cases = [
            ("v24.1.0", Version(24, 1, 0)),
            ("Python 3.12.1", Version(3, 12, 1)),
            ("go version go1.22.3 darwin/arm64", Version(1, 22, 3)),
            (
                "ruby 2.6.10p210 (2022-04-12 revision 67958) [universal.arm64e-darwin26]",
                Version(2, 6, 10),
            ),
            ("openjdk version \"21.0.8\" 2025-07-15", Version(21, 0, 8)),
            ("javac 17", Version(17, 0, 0)),
            ("PHP 8.3.4 (cli) (built: Mar 12 2024)", Version(8, 3, 4)),
            ("PowerShell 7.7.0", Version(7, 7, 0)),
            (
                "swift-driver version: 1.168.6 Apple Swift version 6.4.2 (swiftlang-6.4.2.1.9)",
                Version(6, 4, 2),
            ),
            ("cargo 1.97.0 (abcdef 2026-01-01)", Version(1, 97, 0)),
            ("8.0.100", Version(8, 0, 100)),
        ];
        for (text, want) in cases {
            assert_eq!(parse_version(text), Some(want), "{text}");
        }
        assert_eq!(parse_version("no digits"), None);
        assert_eq!(
            parse_java_version("java version \"1.8.0_281\""),
            Some(Version(8, 0, 0))
        );
        assert_eq!(
            parse_java_version("openjdk version \"17.0.2\""),
            Some(Version(17, 0, 2))
        );
    }

    #[test]
    fn runtimes_are_graded_against_their_minimum() {
        let min = Some(Version(3, 0, 0));
        assert_eq!(grade(false, None, min), Status::Missing);
        assert_eq!(grade(true, Some(Version(2, 6, 10)), min), Status::Outdated);
        assert_eq!(grade(true, Some(Version(3, 0, 0)), min), Status::Ok);
        assert_eq!(grade(true, Some(Version(3, 4, 1)), min), Status::Ok);
        // It runs, but nothing says it is new enough: not a pass.
        assert_eq!(grade(true, None, min), Status::Unknown);
        assert_eq!(grade(true, None, None), Status::Ok);
        assert_eq!(grade(true, Some(Version(1, 0, 0)), None), Status::Ok);
        assert!(Version(22, 6, 0) > Version(22, 5, 9));
    }

    #[test]
    fn install_states_map_to_statuses() {
        assert_eq!(Status::from(Install::Missing), Status::Missing);
        assert_eq!(Status::from(Install::Current), Status::Ok);
        assert_eq!(Status::from(Install::Outdated), Status::Outdated);
        assert_eq!(Status::from(Install::Foreign), Status::Foreign);
        assert_eq!(
            serde_json::to_value(Status::Outdated).unwrap(),
            json!("outdated")
        );
    }

    #[test]
    fn mcp_entries_are_ours_only_when_they_run_this_binary() {
        let exe = Path::new("/opt/bin/rust-anything");
        let entry = |command: &str, args: &[&str], url: bool| Entry {
            command: Some(command.into()),
            args: args.iter().map(|a| a.to_string()).collect(),
            url,
            disabled: false,
        };
        assert_eq!(entry_state(None, exe), Install::Missing);
        assert_eq!(
            entry_state(Some(&entry("/opt/bin/rust-anything", &["mcp"], false)), exe),
            Install::Current
        );
        assert_eq!(
            entry_state(Some(&entry("/old/rust-anything", &["mcp"], false)), exe),
            Install::Outdated
        );
        assert_eq!(
            entry_state(
                Some(&entry("/opt/bin/rust-anything", &["serve"], false)),
                exe
            ),
            Install::Foreign
        );
        assert_eq!(
            entry_state(Some(&entry("/opt/bin/rust-anything", &["mcp"], true)), exe),
            Install::Foreign
        );
        assert_eq!(entry_state(Some(&Entry::default()), exe), Install::Foreign);
        // A server OpenCode keeps disabled is not current.
        let mut disabled = entry("/opt/bin/rust-anything", &["mcp"], false);
        disabled.disabled = true;
        assert_eq!(entry_state(Some(&disabled), exe), Install::Outdated);
    }

    #[cfg(not(windows))]
    #[test]
    fn an_npx_entry_is_current_for_a_copy_run_by_npx() {
        let exe = Path::new(
            "/home/u/.npm/_npx/0a1b2c/node_modules/rust-anything/binaries/linux-x64/rust-anything",
        );
        let entry = |args: &[&str]| Entry {
            command: Some("npx".into()),
            args: args.iter().map(|a| a.to_string()).collect(),
            url: false,
            disabled: false,
        };
        let package = format!("{NAME}@{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            entry_state(Some(&entry(&["-y", &package, "mcp"])), exe),
            Install::Current
        );
        assert_eq!(
            entry_state(Some(&entry(&["-y", "rust-anything@0.0.1", "mcp"])), exe),
            Install::Outdated
        );
        assert_eq!(
            entry_state(
                Some(&entry(&["-y", &package, "mcp"])),
                Path::new("/opt/bin/rust-anything")
            ),
            Install::Outdated
        );
        assert_eq!(
            entry_state(Some(&entry(&["-y", "other-package", "mcp"])), exe),
            Install::Foreign
        );
    }

    #[test]
    fn opencode_entries_come_from_mcp_servers() {
        let home = std::env::temp_dir().join(format!(
            "rust-anything-doctor-opencode-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
        let config = home.join(".config/opencode/opencode.json");
        std::fs::write(
            &config,
            r#"{"mcp":{"servers":{"rust-anything":{"type":"local","command":["/opt/bin/rust-anything","mcp"]}}}}"#,
        )
        .unwrap();
        let exe = Path::new("/opt/bin/rust-anything");
        let entry = read_entry(Agent::OpenCode, &config).unwrap();
        assert_eq!(entry_state(entry.as_ref(), exe), Install::Current);
        assert_eq!(
            entry_state(entry.as_ref(), Path::new("/elsewhere/rust-anything")),
            Install::Outdated
        );
        std::fs::write(
            &config,
            r#"{"mcp":{"servers":{"rust-anything":{"type":"local","command":["/opt/bin/rust-anything","mcp"],"disabled":true}}}}"#,
        )
        .unwrap();
        let entry = read_entry(Agent::OpenCode, &config).unwrap();
        assert_eq!(entry_state(entry.as_ref(), exe), Install::Outdated);
        // Older files list servers in `mcp` itself.
        std::fs::write(
            &config,
            r#"{"mcp":{"rust-anything":{"type":"local","command":["/opt/bin/rust-anything","mcp"]}}}"#,
        )
        .unwrap();
        let entry = read_entry(Agent::OpenCode, &config).unwrap();
        assert_eq!(entry_state(entry.as_ref(), exe), Install::Current);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn skills_are_current_outdated_or_foreign() {
        let ours: Vec<Option<String>> = SKILL_FILES
            .iter()
            .map(|(_, t)| Some(t.to_string()))
            .collect();
        assert_eq!(skill_state(&ours), Install::Current);
        assert_eq!(
            skill_state(&vec![None; SKILL_FILES.len()]),
            Install::Missing
        );
        let mut old = ours.clone();
        old[0] = Some(format!(
            "---\nname: {NAME}\ndescription: old\n---\n\n# Old\n"
        ));
        assert_eq!(skill_state(&old), Install::Outdated);
        let mut partial = ours.clone();
        partial[1] = None;
        assert_eq!(skill_state(&partial), Install::Outdated);
        let mut foreign = ours;
        foreign[0] = Some("---\nname: something-else\n---\n".into());
        assert_eq!(skill_state(&foreign), Install::Foreign);
    }

    #[test]
    fn only_required_problems_fail_the_report() {
        let check = |status, required| Check {
            name: "x".into(),
            status,
            required,
            detail: String::new(),
            fix: None,
        };
        let optional = Report {
            checks: vec![check(Status::Ok, true), check(Status::Missing, false)],
        };
        assert!(optional.ok());
        let required = Report {
            checks: vec![check(Status::Outdated, true)],
        };
        assert!(!required.ok());
    }

    #[test]
    fn the_verdict_names_the_required_checks_that_failed() {
        let check = |name: &str, status, required| Check {
            name: name.into(),
            status,
            required,
            detail: String::new(),
            fix: None,
        };
        let report = Report {
            checks: vec![
                check("cargo", Status::Ok, true),
                check("mcp server", Status::Ok, true),
                check("Claude Code mcp", Status::Missing, true),
                check("Claude Code skill", Status::Missing, true),
                check("node", Status::Missing, false),
            ],
        };
        let text = text(&report);
        assert!(
            text.ends_with(
                "Something required is not in place: Claude Code mcp, Claude Code skill. Run the fix commands above.\n"
            ),
            "{text}"
        );
        let verdict = text.lines().last().unwrap();
        assert!(
            !verdict.contains("cargo") && !verdict.contains("node"),
            "{verdict}"
        );
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["ok"], false);
        assert_eq!(json["checks"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn path_check_says_how_to_install_when_missing() {
        let exe = Path::new("/opt/ra/rust-anything");
        let missing = path_check(exe, None, Platform::Other);
        assert_eq!(missing.status, Status::Missing);
        assert!(missing.detail.contains("not on PATH"));
        assert!(missing.detail.contains("plugin/.mcp.json"), "{missing:?}");
        let fix = missing.fix.unwrap();
        assert!(fix.contains("npm install -g rust-anything"));
        assert!(fix.contains("npm's global bin"), "{fix}");
        assert!(fix.contains("/opt/ra"), "{fix}");
    }

    #[test]
    fn path_check_does_not_suggest_npm_on_windows() {
        let exe = Path::new("/opt/ra/rust-anything");
        let fix = path_check(exe, None, Platform::Windows).fix.unwrap();
        assert!(!fix.contains("npm install"), "{fix}");
        assert!(
            fix.contains("scoop install") && fix.contains("cargo install"),
            "{fix}"
        );
        assert!(fix.contains("scoop bucket add erkamyaman"), "{fix}");
        assert!(fix.contains("(cargo's bin"), "{fix}");
        assert!(!fix.contains("npm's global bin"), "{fix}");
    }

    #[cfg(unix)]
    #[test]
    fn which_in_skips_a_file_that_is_not_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ra-which-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tool");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(which_in(dir.as_os_str(), "tool"), None);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(which_in(dir.as_os_str(), "tool"), Some(file));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_outdated_or_foreign_required_check_is_not_called_missing() {
        let check = |name: &str, status| Check {
            name: name.into(),
            status,
            required: true,
            detail: String::new(),
            fix: Some("run the fix".into()),
        };
        let report = Report {
            checks: vec![
                check("cargo", Status::Ok),
                check("Cursor mcp", Status::Outdated),
                check("Gemini CLI mcp", Status::Foreign),
            ],
        };
        let human = text(&report);
        // The rows above say `outdated` and `foreign`, as `--json` does: the verdict cannot say
        // these checks are missing, or it sends the reader to install what is already there.
        let verdict = human.lines().last().unwrap();
        assert!(!verdict.contains("is missing"), "{human}");
        assert_eq!(
            verdict,
            "Something required is not in place: Cursor mcp, Gemini CLI mcp. Run the fix commands above."
        );
        // A required check that really is missing reads the same way.
        let one = Report {
            checks: vec![check("cargo", Status::Missing)],
        };
        assert_eq!(
            text(&one).lines().last().unwrap(),
            "Something required is not in place: cargo. Run the fix commands above."
        );
    }

    fn runtime_named(name: &str) -> &'static Runtime {
        RUNTIMES.iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn fixes_follow_the_platform() {
        let cc = runtime_named("cc");
        let fix = |platform| runtime_fix(cc, Status::Missing, platform);
        assert_eq!(
            fix(Platform::MacOs).as_deref(),
            Some("xcode-select --install")
        );
        assert_eq!(
            fix(Platform::Windows),
            Some(format!("{BUILD_TOOLS}\n{BUILD_TOOLS_INSTALLED}"))
        );
        assert_eq!(
            fix(Platform::Other).as_deref(),
            Some("sudo apt install build-essential")
        );
        assert_eq!(runtime_fix(cc, Status::Ok, Platform::Windows), None);
    }

    #[test]
    fn windows_fixes_need_no_unix_shell() {
        for r in RUNTIMES {
            for status in [Status::Missing, Status::Outdated] {
                let fix = runtime_fix(r, status, Platform::Windows).unwrap();
                assert!(!fix.contains("| sh"), "{}: {fix}", r.name);
            }
        }
    }

    #[test]
    fn windows_build_tools_fixes_add_the_cpp_workload() {
        for name in ["cargo", "cc"] {
            let fix = runtime_fix(runtime_named(name), Status::Missing, Platform::Windows).unwrap();
            assert!(
                fix.contains("--add Microsoft.VisualStudio.Workload.VCTools"),
                "{name}: {fix}"
            );
        }
    }

    #[test]
    fn windows_cargo_fix_has_one_command_per_line() {
        let fix = runtime_fix(runtime_named("cargo"), Status::Missing, Platform::Windows).unwrap();
        assert_eq!(
            fix.lines().collect::<Vec<_>>(),
            [
                BUILD_TOOLS,
                "winget install Rustlang.Rustup",
                BUILD_TOOLS_INSTALLED
            ]
        );
    }

    #[test]
    fn windows_on_arm_adds_the_arm64_tools() {
        let workload = "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended";
        assert!(BUILD_TOOLS_X64.contains(workload));
        assert!(!BUILD_TOOLS_X64.contains("ARM64"));
        assert!(BUILD_TOOLS_ARM64.contains(workload));
        assert!(
            BUILD_TOOLS_ARM64.ends_with(" --add Microsoft.VisualStudio.Component.VC.Tools.ARM64\"")
        );
        assert_eq!(
            BUILD_TOOLS == BUILD_TOOLS_ARM64,
            cfg!(all(windows, target_arch = "aarch64"))
        );
    }

    #[test]
    fn fixes_of_several_lines_line_up() {
        let report = Report {
            checks: vec![Check {
                name: "cargo".into(),
                status: Status::Missing,
                required: true,
                detail: "not found".into(),
                fix: Some("first\nsecond".into()),
            }],
        };
        let out = text(&report);
        let lines: Vec<_> = out.lines().collect();
        assert!(lines[1].trim_start().starts_with("fix: first"), "{out}");
        assert_eq!(lines[1].find("first"), lines[2].find("second"), "{out}");
    }

    #[test]
    fn adb_is_a_row_of_its_own_and_never_required() {
        // `record`/`diff --profile android` run `adb devices`, so a machine without it should hear
        // about it — but a device is optional, like the NDK and the Rust targets next to it.
        let check = android_adb();
        assert_eq!(check.name, "Android adb");
        assert!(!check.required);
        if check.status != Status::Ok {
            assert!(
                check
                    .fix
                    .as_deref()
                    .is_some_and(|f| f.contains("platform-tools")),
                "a missing adb names the package that installs it: {:?}",
                check.fix
            );
        }
    }

    #[test]
    fn missing_build_tools_name_the_sdkmanager_fix() {
        let check = build_tools_check(Err(anyhow::anyhow!("no d8 in the SDK's build-tools")));
        assert_eq!(check.name, "Android build-tools");
        assert!(!check.required);
        assert_eq!(check.status, Status::Missing);
        assert!(check.detail.contains("no d8"), "{}", check.detail);
        assert!(
            check.fix.as_deref()
                == Some("sdkmanager \"build-tools;35.0.0\" \"platforms;android-35\""),
            "fix command must be directly executable in Bash: {:?}",
            check.fix,
        );
    }

    #[test]
    fn php_requires_the_ffi_extension_and_stays_optional() {
        let php = runtime_named("php");
        let banner = Some("PHP 8.3.4 (cli) (built: Mar 12 2024)");
        assert!(php_has_ffi("[PHP Modules]\nCore\nFFI\njson\n"));
        assert!(php_has_ffi("  ffi \n"));
        assert!(!php_has_ffi("[PHP Modules]\nCore\nfileinfo\njson\n"));
        assert!(!php_has_ffi(
            "PHP Warning: Unable to load dynamic library 'ffi'\n[PHP Modules]\nCore\n"
        ));

        let loaded = runtime_check(
            php,
            banner,
            Some("[PHP Modules]\nCore\nFFI\n"),
            Platform::Other,
        );
        assert_eq!(loaded.status, Status::Ok);
        assert!(!loaded.required);
        assert!(loaded.detail.ends_with("(FFI loaded)"), "{}", loaded.detail);
        assert_eq!(loaded.fix, None);

        for platform in [Platform::MacOs, Platform::Windows, Platform::Other] {
            let no_ffi = runtime_check(php, banner, Some("[PHP Modules]\nCore\n"), platform);
            assert_eq!(no_ffi.status, Status::Missing);
            assert!(!no_ffi.required);
            assert!(
                no_ffi.detail.contains("FFI extension not loaded"),
                "{}",
                no_ffi.detail
            );
            let fix = no_ffi.fix.as_deref().expect("a fix when FFI is missing");
            assert!(fix.contains("extension=ffi"), "{platform:?}: {fix}");
            assert!(!fix.contains("| sh"), "{platform:?}: {fix}");
            assert!(
                Report {
                    checks: vec![no_ffi]
                }
                .ok(),
                "missing FFI stays optional"
            );
        }

        let probe_failed = runtime_check(php, banner, None, Platform::Other);
        assert_eq!(probe_failed.status, Status::Missing);
        assert!(probe_failed.detail.contains("`php -m` failed"));
        assert!(probe_failed.fix.is_some());

        let old = runtime_check(php, Some("PHP 7.4.33 (cli)"), None, Platform::Other);
        assert_eq!(old.status, Status::Outdated);
        assert!(old.detail.contains("needs 8.0+"));
    }

    #[test]
    fn a_runtime_whose_version_cannot_be_read_is_unknown_not_ok() {
        // A wrapper or a shim can answer `--version` with no number: it runs, but nothing says it
        // is new enough, and a required one must not pass `doctor` on that.
        let cargo = runtime_named("cargo");
        let shim = runtime_check(cargo, Some("cargo (shim)"), None, Platform::Other);
        assert_eq!(shim.status, Status::Unknown);
        assert!(
            shim.detail
                .contains("`cargo --version` printed `cargo (shim)`, which holds no version")
                && shim.detail.contains("needs 1.97+"),
            "{}",
            shim.detail
        );
        assert_eq!(shim.fix.as_deref(), Some("rustup update stable"));
        let report = Report { checks: vec![shim] };
        assert!(!report.ok(), "an unknown required runtime fails doctor");
        assert_eq!(report.missing_required(), ["cargo"]);
        assert!(
            text(&report).starts_with("unknown   cargo"),
            "{}",
            text(&report)
        );

        let silent = runtime_check(runtime_named("node"), Some(""), None, Platform::Other);
        assert_eq!(silent.status, Status::Unknown);
        assert!(
            silent.detail.contains("printed nothing"),
            "{}",
            silent.detail
        );
        assert!(silent.fix.is_some());
        assert!(
            Report {
                checks: vec![silent]
            }
            .ok(),
            "an unknown optional runtime is reported but does not fail doctor"
        );
    }

    #[test]
    fn a_jvm_options_notice_is_not_read_as_the_version() {
        // `java -version` with JAVA_TOOL_OPTIONS set, as in a container behind a proxy: the first
        // number of the first line is the proxy's address, 127, which passed the minimum of 17.
        let stderr = "Picked up JAVA_TOOL_OPTIONS: -Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort=36049\n\
                      Picked up _JAVA_OPTIONS: -XX:+UnlockDiagnosticVMOptions\n\
                      NOTE: Picked up JDK_JAVA_OPTIONS: -Xss4m\n\
                      openjdk version \"11.0.2\" 2019-01-15\n\
                      OpenJDK Runtime Environment 18.9 (build 11.0.2+9)\n";
        assert_eq!(banner_line(stderr), "openjdk version \"11.0.2\" 2019-01-15");
        let java = runtime_check(
            runtime_named("java"),
            Some(banner_line(stderr)),
            None,
            Platform::Other,
        );
        assert_eq!(java.status, Status::Outdated, "{}", java.detail);
        assert_eq!(
            parse_java_version(banner_line(stderr)),
            Some(Version(11, 0, 2))
        );
        // Only the JVM's own notices are passed over: a banner that happens to start with the
        // words is still the banner, and a program that prints nothing else leaves nothing.
        assert!(!is_jvm_options_notice("Picked up the pieces 2.0"));
        assert_eq!(banner_line("\n  ruby 3.3.6\n"), "ruby 3.3.6");
        assert_eq!(
            banner_line("Picked up JAVA_TOOL_OPTIONS: -Dx=1\n"),
            "",
            "a notice alone holds no banner"
        );
    }
    #[test]
    fn install_md_names_the_runtime_minimums_doctor_checks() {
        // docs/install.md lists the runtimes `record`, `diff` and `bench` run the original in; it
        // must not promise an older version than `doctor` accepts, or leave a checked one out.
        let doc = include_str!("../docs/install.md")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let named = [
            ("node", "Node"),
            ("python3", "Python"),
            ("go", "Go"),
            ("ruby", "Ruby"),
            ("javac", "JDK"),
            ("php", "PHP"),
            ("pwsh", "PowerShell"),
            ("swiftc", "Swift"),
        ];
        for r in RUNTIMES.iter().filter(|r| r.minimum.is_some()) {
            assert!(
                matches!(r.name, "cargo" | "java") || named.iter().any(|(n, _)| *n == r.name),
                "add {} to this list and to docs/install.md",
                r.name
            );
        }
        for (name, label) in named {
            let Version(major, minor, _) = minimum(name).unwrap();
            let version = if minor == 0 {
                major.to_string()
            } else {
                format!("{major}.{minor}")
            };
            let text = format!("{label} {version}+");
            assert!(
                doc.contains(&text),
                "docs/install.md should say `{text}`, as doctor does"
            );
        }
        for runtime in ["`kotlinc`", ".NET SDK"] {
            assert!(
                doc.contains(runtime),
                "docs/install.md should name {runtime}"
            );
        }
    }
}
