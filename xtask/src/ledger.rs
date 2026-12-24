use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use asrs_parity::json::{self, Json};
use toml::Value;

use crate::{Result, cargo, host, workspace_root};

const USAGE: &str = r#"usage: cargo xtask test [--ledger <file>] [<cargo test arguments>]

Runs `cargo test` with the arguments, or `--workspace --locked --no-fail-fast` without any.
With a ledger every listed test must fail and every other test must pass; a listed test that
passes, is ignored or is gone fails the run until its entry is deleted. A ledger file that does
not exist means that nothing may fail. Doctests cannot be listed.

The ledger is TOML. One entry per failing test:

  [[test]]
  unit = "S1-JS"                          # the unit that makes it pass and deletes the entry
  package = "asrs-js"
  target = "test number_vectors"          # or "lib", "bin <name>", "example <name>"
  name = "format::exponents"              # left out where the target has harness = false
  platforms = ["x86_64-pc-windows-msvc"]  # only these target triples; default all
  features = ["asrs-app/parity"]          # only runs with exactly these --features, [] for runs
                                          # with none; default every run

An entry whose target the run did not build or whose test it filtered out is left alone.

One entry per failing capture, checked by `pixel compare`, `canvas run`, `canvas diff`, `ui run`
and `text run` when they are given --ledger:

  [[capture]]
  unit = "S1-SWL"
  suite = "pixel"                         # or "canvas", "ui", "text"
  scenario = "hub-empty"                  # for the other suites the scene
  platform = "linux"                      # or "macos", "windows"
  fonts = "stock"                         # Linux only: the fontconfig profile; default both
  scale = 2                               # not for canvas
  theme = "dark"                          # pixel only: the other suites' scenes are named for it
  capture = "launch"                      # pixel only: the capture, "files", "focus" or "colour
                                          # patch"; left out for a variant that has no port run"#;

/// The targets of `.github/workflows/ci.yml`.
const TRIPLES: [&str; 5] = [
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
];
const PLATFORMS: [&str; 3] = ["linux", "macos", "windows"];
const FONTS: [&str; 2] = ["gray", "stock"];
const THEMES: [&str; 2] = ["dark", "light"];
const PLAIN: [&str; 3] = ["--workspace", "--locked", "--no-fail-fast"];

/// First argument of the cargo runner that records each test process.
const RECORD: &str = "__record";

pub fn run(args: &[String]) -> Result {
    if let [first, rest @ ..] = args
        && first == RECORD
    {
        return record(rest);
    }
    if matches!(args, [only] if only == "help" || only == "--help") {
        eprintln!("{USAGE}");
        return Ok(());
    }
    let (path, mut args) = take_option(args)?;
    if args.is_empty() {
        args = PLAIN.map(str::to_owned).to_vec();
    }
    let ledger = match &path {
        Some(path) => Ledger::load(path)?,
        None => None,
    };
    let Some(ledger) = ledger else {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        return cargo(&[&["test"], &args[..]].concat());
    };
    let exe = std::env::current_exe().map_err(|e| format!("the path of xtask: {e}"))?;
    let recorder = [exe.display().to_string(), "test".into(), RECORD.into()];
    let run = collect(&workspace_root(), &recorder, &args)?;
    let report = compare(&ledger.tests, &run);
    report.print(&run);
    report.result("test")
}

fn take_option(args: &[String]) -> Result<(Option<PathBuf>, Vec<String>)> {
    let mut path = None;
    let mut rest = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let given = match arg.strip_prefix("--ledger") {
            Some("") => iter.next().map(String::as_str),
            Some(value) if value.starts_with('=') => Some(&value[1..]),
            _ => {
                rest.push(arg.clone());
                if arg == "--" {
                    rest.extend(iter.by_ref().cloned());
                }
                continue;
            }
        };
        let given = given
            .filter(|v| !v.is_empty() && !v.starts_with('-'))
            .ok_or("--ledger needs a file")?;
        if path.replace(PathBuf::from(given)).is_some() {
            return Err("--ledger given twice".to_owned());
        }
    }
    Ok((path, rest))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TestId {
    package: String,
    target: String,
    /// None is the process of a target without libtest's harness.
    name: Option<String>,
}

impl fmt::Display for TestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.package, self.target)?;
        match &self.name {
            Some(name) => write!(f, " {name}"),
            None => Ok(()),
        }
    }
}

#[derive(Debug)]
struct TestEntry {
    unit: String,
    id: TestId,
    platforms: Option<BTreeSet<String>>,
    features: Option<BTreeSet<String>>,
}

impl TestEntry {
    fn applies(&self, run: &Run) -> bool {
        let platform = self.platforms.as_ref();
        let features = self.features.as_ref();
        platform.is_none_or(|p| p.contains(&run.triple))
            && features.is_none_or(|f| *f == run.features)
    }

    fn overlaps(&self, other: &Self) -> bool {
        let platforms = match (&self.platforms, &other.platforms) {
            (Some(a), Some(b)) => !a.is_disjoint(b),
            _ => true,
        };
        let features = match (&self.features, &other.features) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        self.id == other.id && platforms && features
    }
}

/// One gated image of a raster suite, or for `pixel` also a variant's other comparisons.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Shot {
    pub scenario: String,
    pub scale: Option<u32>,
    pub theme: Option<String>,
    pub capture: Option<String>,
}

impl Shot {
    pub fn scene(name: &str, scale: Option<u32>) -> Self {
        Self {
            scenario: name.to_owned(),
            scale,
            theme: None,
            capture: None,
        }
    }

    pub fn same_variant(&self, other: &Self) -> bool {
        (&self.scenario, self.scale, &self.theme) == (&other.scenario, other.scale, &other.theme)
    }
}

impl fmt::Display for Shot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.scenario)?;
        if let Some(scale) = self.scale {
            write!(f, " {scale}x")?;
        }
        for part in [&self.theme, &self.capture].into_iter().flatten() {
            write!(f, " {part}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct CaptureEntry {
    unit: String,
    suite: String,
    platform: String,
    fonts: Option<String>,
    shot: Shot,
}

#[derive(Debug, Default)]
pub(crate) struct Ledger {
    tests: Vec<TestEntry>,
    captures: Vec<CaptureEntry>,
}

struct Fields<'a> {
    table: &'a toml::Table,
    context: String,
}

impl<'a> Fields<'a> {
    fn new(value: &'a Value, context: String, known: &[&str]) -> Result<Self> {
        let table = value
            .as_table()
            .ok_or_else(|| format!("{context}: not a table"))?;
        match table.keys().find(|k| !known.contains(&k.as_str())) {
            Some(key) => Err(format!("{context}: unknown key {key}")),
            None => Ok(Self { table, context }),
        }
    }

    fn string(&self, key: &str) -> Result<Option<String>> {
        match self.table.get(key) {
            None => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.clone())),
            Some(_) => Err(format!("{}: {key} is not a non-empty string", self.context)),
        }
    }

    fn required(&self, key: &str) -> Result<String> {
        self.string(key)?
            .ok_or_else(|| format!("{}: no {key}", self.context))
    }

    fn one_of(&self, key: &str, known: &[&str]) -> Result<Option<String>> {
        let value = self.string(key)?;
        match value.as_deref().filter(|v| !known.contains(v)) {
            Some(v) => Err(format!(
                "{}: {key} {v:?} is not one of {}",
                self.context,
                known.join(", ")
            )),
            None => Ok(value),
        }
    }

    fn strings(&self, key: &str) -> Result<Option<BTreeSet<String>>> {
        let Some(value) = self.table.get(key) else {
            return Ok(None);
        };
        value
            .as_array()
            .and_then(|a| a.iter().map(|v| Some(v.as_str()?.to_owned())).collect())
            .map(Some)
            .ok_or_else(|| format!("{}: {key} is not an array of strings", self.context))
    }
}

impl Ledger {
    /// None when there is no such file.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)
                .map(Some)
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("no ledger at {}, so nothing may fail", path.display());
                Ok(None)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let table: toml::Table = text.parse().map_err(|e| format!("{e}"))?;
        let mut ledger = Self::default();
        for (key, value) in &table {
            let entries = value
                .as_array()
                .ok_or_else(|| format!("{key} is not an array of tables"))?;
            for (i, value) in entries.iter().enumerate() {
                let context = format!("{key} entry {}", i + 1);
                match key.as_str() {
                    "test" => ledger.tests.push(test_entry(value, context)?),
                    "capture" => ledger.captures.push(capture_entry(value, context)?),
                    _ => return Err(format!("unknown section {key}")),
                }
            }
        }
        for (i, a) in ledger.tests.iter().enumerate() {
            if ledger.tests[..i].iter().any(|b| a.overlaps(b)) {
                return Err(format!("{} is listed twice", a.id));
            }
        }
        for (i, a) in ledger.captures.iter().enumerate() {
            let same = |b: &CaptureEntry| {
                let fonts = a.fonts.is_none() || b.fonts.is_none() || a.fonts == b.fonts;
                (&a.suite, &a.platform, &a.shot) == (&b.suite, &b.platform, &b.shot) && fonts
            };
            if ledger.captures[..i].iter().any(same) {
                return Err(format!(
                    "{} {} on {} is listed twice",
                    a.suite, a.shot, a.platform
                ));
            }
        }
        Ok(ledger)
    }
}

fn test_entry(value: &Value, context: String) -> Result<TestEntry> {
    let known = ["unit", "package", "target", "name", "platforms", "features"];
    let fields = Fields::new(value, context, &known)?;
    let target = fields.required("target")?;
    let named = target.split_once(' ').is_some_and(|(kind, name)| {
        ["test", "bin", "example", "bench"].contains(&kind) && !name.is_empty()
    });
    if target != "lib" && !named {
        return Err(format!(
            "{}: target {target:?} is not \"lib\" or a kind and a name, like \"test vectors\"",
            fields.context
        ));
    }
    let platforms = fields.strings("platforms")?;
    if let Some(platforms) = &platforms {
        if platforms.is_empty() {
            return Err(format!("{}: platforms is empty", fields.context));
        }
        if let Some(p) = platforms.iter().find(|p| !TRIPLES.contains(&p.as_str())) {
            return Err(format!(
                "{}: platform {p:?} is not one of {}",
                fields.context,
                TRIPLES.join(", ")
            ));
        }
    }
    Ok(TestEntry {
        unit: fields.required("unit")?,
        id: TestId {
            package: fields.required("package")?,
            target,
            name: fields.string("name")?,
        },
        platforms,
        features: fields.strings("features")?,
    })
}

fn capture_entry(value: &Value, context: String) -> Result<CaptureEntry> {
    let known = [
        "unit", "suite", "scenario", "platform", "fonts", "scale", "theme", "capture",
    ];
    let fields = Fields::new(value, context, &known)?;
    let context = &fields.context;
    let suite = fields
        .one_of("suite", &["pixel", "canvas", "ui", "text"])?
        .ok_or_else(|| format!("{context}: no suite"))?;
    let platform = fields
        .one_of("platform", &PLATFORMS)?
        .ok_or_else(|| format!("{context}: no platform"))?;
    let fonts = fields.one_of("fonts", &FONTS)?;
    if fonts.is_some() && platform != "linux" {
        return Err(format!("{context}: {platform} has no font profiles"));
    }
    let scale = match fields.table.get("scale") {
        None => None,
        Some(Value::Integer(n @ 1..=2)) => Some(*n as u32),
        Some(_) => return Err(format!("{context}: scale is not 1 or 2")),
    };
    let theme = fields.one_of("theme", &THEMES)?;
    let capture = fields.string("capture")?;
    let pixel = suite == "pixel";
    for (key, given, wanted) in [
        ("scale", scale.is_some(), suite != "canvas"),
        ("theme", theme.is_some(), pixel),
    ] {
        if given != wanted {
            let verb = if wanted { "need" } else { "have no" };
            return Err(format!("{context}: {suite} captures {verb} {key}"));
        }
    }
    if capture.is_some() && !pixel {
        return Err(format!("{context}: {suite} captures have no capture"));
    }
    Ok(CaptureEntry {
        unit: fields.required("unit")?,
        shot: Shot {
            scenario: fields.required("scenario")?,
            scale,
            theme,
            capture,
        },
        suite,
        platform,
        fonts,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Passed,
    Failed,
    Ignored,
    /// In the target, but not selected by the run's filters.
    Filtered,
}

impl Verdict {
    const ALL: [(Self, &str); 4] = [
        (Self::Passed, "passed"),
        (Self::Failed, "failed"),
        (Self::Ignored, "ignored"),
        (Self::Filtered, "filtered"),
    ];

    fn name(self) -> &'static str {
        let named = Self::ALL.iter().find(|(v, _)| *v == self);
        named.expect("every verdict is listed").1
    }

    fn parse(name: &str) -> Option<Self> {
        Some(Self::ALL.iter().find(|(_, n)| *n == name)?.0)
    }
}

/// What one `cargo test` did.
#[derive(Debug, Default)]
struct Run {
    triple: String,
    features: BTreeSet<String>,
    /// Every target of every package, also the ones the run left out.
    known: BTreeSet<(String, String)>,
    ran: BTreeSet<(String, String)>,
    verdicts: BTreeMap<TestId, Verdict>,
    /// Failures no single test explains, which no entry can cover.
    problems: Vec<String>,
}

#[derive(Debug, Default)]
struct Report {
    /// Failures the ledger lists, with their unit.
    pending: Vec<(String, String)>,
    outside: usize,
    problems: Vec<String>,
    /// Entries for the failures the ledger does not list.
    missing: Vec<String>,
}

impl Report {
    fn print(&self, run: &Run) {
        let features: Vec<&str> = run.features.iter().map(String::as_str).collect();
        let features = match features.as_slice() {
            [] => String::new(),
            features => format!(" with {}", features.join(",")),
        };
        self.print_as("tests", &format!("{}{features}", run.triple));
    }

    fn print_as(&self, what: &str, on: &str) {
        let mut units: BTreeMap<&str, usize> = BTreeMap::new();
        for (unit, _) in &self.pending {
            *units.entry(unit).or_default() += 1;
        }
        eprintln!(
            "\nledger: {} listed {what} fail as listed on {on}, {} entries are outside this run",
            self.pending.len(),
            self.outside
        );
        for (unit, count) in units {
            eprintln!("  {unit}: {count}");
        }
        for problem in &self.problems {
            eprintln!("FAIL {problem}");
        }
        if !self.missing.is_empty() {
            eprintln!("\nentries for the failures that are not listed:\n");
            for entry in &self.missing {
                eprintln!("{entry}");
            }
        }
    }

    fn result(&self, what: &str) -> Result {
        match self.problems.len() {
            0 => Ok(()),
            n => Err(format!("{what}: {n} differences from the ledger")),
        }
    }
}

fn compare(entries: &[TestEntry], run: &Run) -> Report {
    let mut report = Report {
        problems: run.problems.clone(),
        ..Default::default()
    };
    let mut listed = BTreeSet::new();
    for entry in entries {
        let (id, unit) = (&entry.id, &entry.unit);
        if !entry.applies(run) {
            report.outside += 1;
            continue;
        }
        listed.insert(id);
        let target = (id.package.clone(), id.target.clone());
        let problem = match run.verdicts.get(id) {
            Some(Verdict::Failed) => {
                report.pending.push((unit.clone(), id.to_string()));
                continue;
            }
            Some(Verdict::Filtered) => {
                report.outside += 1;
                continue;
            }
            Some(Verdict::Passed) => "is listed and passes: delete its entry",
            Some(Verdict::Ignored) => "is listed and ignored, so it cannot fail",
            None if run.ran.contains(&target) => match id.name {
                Some(_) => {
                    "is listed, but its target has no such test in this run: fix or delete its \
                     entry, or give it the features it needs"
                }
                None => "is listed without a name, but its target names its tests",
            },
            None if run.known.contains(&target) => {
                report.outside += 1;
                continue;
            }
            None => "is listed, but the workspace has no such target",
        };
        report.problems.push(format!("{id} ({unit}) {problem}"));
    }
    for (id, verdict) in &run.verdicts {
        if *verdict == Verdict::Failed && !listed.contains(id) {
            report
                .problems
                .push(format!("{id} fails and is not listed"));
            let mut entry = vec![("package", &id.package), ("target", &id.target)];
            entry.extend(id.name.as_ref().map(|name| ("name", name)));
            report.missing.push(entry_text("test", &entry));
        }
    }
    report
}

/// A ledger entry with an empty unit, which the ledger refuses until one is filled in.
fn entry_text(section: &str, fields: &[(&str, &String)]) -> String {
    let mut text = format!("[[{section}]]\nunit = \"\"\n");
    for (key, value) in fields {
        let value = match key {
            &"scale" => (*value).clone(),
            _ => Value::String((*value).clone()).to_string(),
        };
        text += &format!("{key} = {value}\n");
    }
    text
}

/// What a raster command compared.
pub(crate) struct Captures<'a> {
    pub suite: &'static str,
    /// As `std::env::consts::OS` spells it.
    pub platform: &'a str,
    /// Each comparison and whether it passed.
    pub results: &'a [(Shot, bool)],
    /// Whether the run compared the variant or scene of a listed capture.
    pub covers: &'a dyn Fn(&Shot) -> bool,
    /// Whether a listed capture outside the run could exist.
    pub exists: &'a dyn Fn(&Shot) -> bool,
}

/// The ledger of a raster command's `--ledger`, and its other arguments.
pub(crate) fn take_ledger(args: &[String]) -> Result<(Option<Ledger>, Vec<String>)> {
    let (path, rest) = take_option(args)?;
    let ledger = match path {
        Some(path) => Some(Ledger::load(&path)?.unwrap_or_default()),
        None => None,
    };
    Ok((ledger, rest))
}

/// Holds a raster command's results against the captures section of the ledger.
pub(crate) fn check_captures(ledger: &Ledger, captures: &Captures<'_>) -> Result {
    let fonts = match captures.platform {
        "linux" => host::font_profile(),
        _ => None,
    };
    let report = compare_captures(&ledger.captures, captures, fonts.as_deref())?;
    report.print_as(
        "captures",
        &match &fonts {
            Some(fonts) => format!("{} under {fonts}", captures.platform),
            None => captures.platform.to_owned(),
        },
    );
    report.result(captures.suite)
}

fn compare_captures(
    entries: &[CaptureEntry],
    captures: &Captures<'_>,
    fonts: Option<&str>,
) -> Result<Report> {
    let Captures {
        suite, platform, ..
    } = *captures;
    let mut report = Report::default();
    let mut listed = BTreeSet::new();
    for entry in entries.iter().filter(|e| e.suite == suite) {
        let (shot, unit) = (&entry.shot, &entry.unit);
        if entry.platform != platform {
            report.outside += 1;
            continue;
        }
        if let Some(wanted) = &entry.fonts {
            let profile = fonts.filter(|f| FONTS.contains(f)).ok_or_else(|| {
                format!(
                    "{suite} {shot} is listed under the {wanted} font profile: set \
                     FONTCONFIG_FILE to the gray.conf or stock.conf of this run"
                )
            })?;
            if profile != wanted {
                report.outside += 1;
                continue;
            }
        }
        listed.insert(shot);
        let found = captures.results.iter().find(|(s, _)| s == shot);
        let problem = match found {
            Some((_, false)) => {
                report.pending.push((unit.clone(), shot.to_string()));
                continue;
            }
            Some((_, true)) => "is listed and passes: delete its entry",
            None if (captures.covers)(shot) => {
                "is listed, but the run has no such capture: fix or delete its entry"
            }
            None if (captures.exists)(shot) => {
                report.outside += 1;
                continue;
            }
            None => "is listed, but there is no such scenario",
        };
        let problem = format!("{suite} {shot} ({unit}) {problem}");
        report.problems.push(problem);
    }
    for (shot, pass) in captures.results {
        if *pass || listed.contains(shot) {
            continue;
        }
        let problem = format!("{suite} {shot} fails and is not listed");
        report.problems.push(problem);
        let (suite, platform) = (suite.to_owned(), platform.to_owned());
        let scale = shot.scale.map(|s| s.to_string());
        let mut entry = vec![
            ("suite", &suite),
            ("scenario", &shot.scenario),
            ("platform", &platform),
        ];
        entry.extend(scale.as_ref().map(|s| ("scale", s)));
        entry.extend(shot.theme.as_ref().map(|t| ("theme", t)));
        entry.extend(shot.capture.as_ref().map(|c| ("capture", c)));
        report.missing.push(entry_text("capture", &entry));
    }
    Ok(report)
}

fn option_values(args: &[String], names: &[&str]) -> Vec<String> {
    let mut values = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        for name in names {
            if arg == name {
                values.extend(iter.next().cloned());
            } else if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
                values.push(value.to_owned());
            } else if let Some(value) = arg.strip_prefix(name).filter(|_| !name.starts_with("--")) {
                values.push(value.to_owned());
            }
        }
    }
    values
}

fn output(command: &mut Command, what: &str) -> Result<String> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("running {what}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{what} failed ({})", output.status));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("{what}: {e}"))
}

fn text(value: &Json, key: &str) -> Result<String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| format!("cargo printed no {key}"))
}

/// A cargo target as entries name it. None for build scripts.
fn target_label(target: &Json) -> Result<Option<String>> {
    let kinds = target.get("kind").and_then(Json::as_array);
    let kind = kinds
        .and_then(<[Json]>::first)
        .and_then(Json::as_str)
        .map(|k| k.to_string_lossy())
        .ok_or("cargo printed a target without a kind")?;
    Ok(match kind.as_str() {
        "custom-build" => None,
        "test" | "bin" | "example" | "bench" => Some(format!("{kind} {}", text(target, "name")?)),
        _ => Some("lib".to_owned()),
    })
}

/// Whether libtest runs a target, which cargo's own output does not say.
fn has_libtest(manifest: &toml::Table, label: &str) -> bool {
    let target = match label.split_once(' ') {
        None => manifest.get("lib"),
        Some((kind, name)) => manifest
            .get(kind)
            .and_then(Value::as_array)
            .and_then(|targets| {
                let named = |t: &&Value| t.get("name").and_then(Value::as_str) == Some(name);
                targets.iter().find(named)
            }),
    };
    target
        .and_then(|t| t.get("harness"))
        .and_then(Value::as_bool)
        != Some(false)
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `cargo test` in `root` with a runner that records each test process and reports success,
/// so that cargo itself fails only on what is not recorded: doctests, and the runner.
fn collect(root: &Path, recorder: &[String], args: &[String]) -> Result<Run> {
    let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (cargo_args, test_args) = args.split_at(split);
    for (args, refused) in [
        (
            cargo_args,
            &["--no-run", "--all-features", "--no-default-features"][..],
        ),
        (test_args, &["--list", "--logfile", "--format"][..]),
    ] {
        let name = |a: &String| a.split('=').next().unwrap_or_default().to_owned();
        if let Some(arg) = args.iter().find(|a| refused.contains(&name(a).as_str())) {
            return Err(format!("{arg} cannot be used with a ledger"));
        }
    }
    let command = |program: &str, variable: &str| {
        let mut command = Command::new(std::env::var(variable).unwrap_or(program.to_owned()));
        command.current_dir(root);
        command
    };
    let version = output(command("rustc", "RUSTC").arg("-vV"), "rustc -vV")?;
    let host = version
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .ok_or("rustc -vV names no host")?;
    let triple = option_values(cargo_args, &["--target"]);
    let triple = triple.last().map_or(host, String::as_str).to_owned();
    let features = option_values(cargo_args, &["--features", "-F"]);
    let mut run = Run {
        features: features
            .iter()
            .flat_map(|f| f.split([',', ' ']))
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .collect(),
        ..Default::default()
    };

    eprintln!("$ cargo test --no-run {}", cargo_args.join(" "));
    let built = output(
        command("cargo", "CARGO")
            .args(["test", "--no-run"])
            .arg("--message-format=json-render-diagnostics")
            .args(cargo_args),
        "cargo test --no-run",
    )?;
    // Without a platform cargo would download the other platforms' dependencies.
    let metadata = output(
        command("cargo", "CARGO")
            .args(["metadata", "--format-version", "1", "--filter-platform"])
            .arg(&triple),
        "cargo metadata",
    )?;
    let metadata = json::parse(&metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let packages = metadata.get("packages").and_then(Json::as_array);
    let mut names = BTreeMap::new();
    for package in packages.ok_or("cargo metadata printed no packages")? {
        let name = text(package, "name")?;
        for target in package
            .get("targets")
            .and_then(Json::as_array)
            .unwrap_or(&[])
        {
            if let Some(label) = target_label(target)? {
                run.known.insert((name.clone(), label));
            }
        }
        names.insert(text(package, "id")?, name);
    }

    let dir = TempDir(std::env::temp_dir().join(format!("asrs-ledger-{}", std::process::id())));
    fs::create_dir_all(&dir.0).map_err(|e| format!("{}: {e}", dir.0.display()))?;
    let mut processes = Vec::new();
    for line in built.lines().filter(|l| l.starts_with('{')) {
        let message = json::parse(line).map_err(|e| format!("cargo's message {line}: {e}"))?;
        let test = message.get("profile").and_then(|p| p.get("test"));
        if test != Some(&Json::Bool(true))
            || !matches!(message.get("executable"), Some(Json::String(_)))
        {
            continue;
        }
        let id = text(&message, "package_id")?;
        let package = names
            .get(&id)
            .ok_or_else(|| format!("cargo metadata has no package {id}"))?;
        let target = message.get("target").ok_or("cargo printed no target")?;
        let label = target_label(target)?.ok_or("cargo built a build script as a test")?;
        let manifest = PathBuf::from(text(&message, "manifest_path")?);
        let manifest: toml::Table = fs::read_to_string(&manifest)
            .map_err(|e| e.to_string())
            .and_then(|t| t.parse().map_err(|e| format!("{e}")))
            .map_err(|e| format!("{}: {e}", manifest.display()))?;
        let record = Record::of(&dir.0, Path::new(&text(&message, "executable")?))?;
        if record.plan.exists() {
            return Err(format!(
                "two test executables are named {}",
                record.plan.display()
            ));
        }
        let harness = has_libtest(&manifest, &label);
        write(&record.plan, if harness { LIBTEST } else { "" })?;
        processes.push((package.clone(), label, record));
    }

    let runner: Vec<Value> = recorder
        .iter()
        .chain([&dir.0.display().to_string()])
        .map(|part| Value::String(part.clone()))
        .collect();
    eprintln!("$ cargo test {}", args.join(" "));
    let mut cargo = command("cargo", "CARGO");
    cargo
        .arg("--config")
        .arg(format!("target.{triple}.runner={}", Value::Array(runner)))
        .arg("test")
        .args(cargo_args);
    if !cargo_args.iter().any(|a| a == "--no-fail-fast") {
        cargo.arg("--no-fail-fast");
    }
    let status = cargo
        .args(test_args)
        .status()
        .map_err(|e| format!("running cargo test: {e}"))?;
    if !status.success() {
        run.problems.push(format!(
            "cargo test failed on something other than a recorded test, such as a doctest ({status})"
        ));
    }
    for (package, label, record) in processes {
        let Ok(text) = fs::read_to_string(&record.result) else {
            run.problems
                .push(format!("{package} {label} did not finish"));
            continue;
        };
        for line in text.lines() {
            let (verdict, name) = line.split_once('\t').ok_or("a malformed test record")?;
            let Some(verdict) = Verdict::parse(verdict) else {
                run.problems.push(format!("{package} {label} {name}"));
                continue;
            };
            let id = TestId {
                package: package.clone(),
                target: label.clone(),
                name: (!name.is_empty()).then(|| name.to_owned()),
            };
            run.verdicts.insert(id, verdict);
        }
        run.ran.insert((package, label));
    }
    run.triple = triple;
    Ok(run)
}

const LIBTEST: &str = "libtest";
const PROBLEM: &str = "problem";

/// The files a test process is recorded in, named after its executable, which has a hash.
struct Record {
    plan: PathBuf,
    result: PathBuf,
    log: PathBuf,
}

impl Record {
    fn of(dir: &Path, exe: &Path) -> Result<Self> {
        let name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{}: no file name", exe.display()))?;
        let file = |extension: &str| dir.join(format!("{name}.{extension}"));
        Ok(Self {
            plan: file("plan"),
            result: file("result"),
            log: file("log"),
        })
    }
}

fn write(path: &Path, text: &str) -> Result {
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The cargo runner: `<dir> <executable> <arguments>`.
fn record(args: &[String]) -> Result {
    let [dir, exe, args @ ..] = args else {
        return Err(USAGE.to_owned());
    };
    let record = Record::of(Path::new(dir), Path::new(exe))?;
    let status = |args: &[&str]| {
        Command::new(exe)
            .args(args)
            .status()
            .map_err(|e| format!("running {exe}: {e}"))
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Ok(plan) = fs::read_to_string(&record.plan) else {
        // rustdoc runs doctests through the runner too.
        std::process::exit(status(&args)?.code().unwrap_or(101));
    };
    if plan != LIBTEST {
        let status = status(&args)?;
        let verdict = match status.success() {
            true => Verdict::Passed,
            false => Verdict::Failed,
        };
        if verdict == Verdict::Failed {
            eprintln!("ledger: {exe}: {status}");
        }
        return write(&record.result, &format!("{}\t\n", verdict.name()));
    }

    let log = record.log.display().to_string();
    let logged = |args: &[&str], names: &BTreeSet<String>| -> Result<_> {
        let _ = fs::remove_file(&record.log);
        let status = status(&[&["--logfile", &log], args].concat())?;
        let text = fs::read_to_string(&record.log)
            .map_err(|e| format!("{exe} wrote no log ({status}): {e}"))?;
        Ok((status, log_verdicts(&text, names)))
    };
    let selected = listed_tests(exe, &args)?;
    let (status, mut verdicts) = logged(&args, &selected)?;
    let unfinished: Vec<&String> = selected
        .iter()
        .filter(|n| !verdicts.contains_key(*n))
        .collect();
    let reported = verdicts.values().any(|v| *v == Verdict::Failed);
    let mut explained =
        unfinished.is_empty() && (status.success() || reported && status.code() == Some(101));
    if !unfinished.is_empty() {
        eprintln!(
            "ledger: {exe}: {status}, so its {} unfinished tests run again one at a time",
            unfinished.len()
        );
    }
    let ignored = ["--include-ignored", "--ignored"];
    let ignored = args.iter().copied().find(|a| ignored.contains(a));
    let mut alone = BTreeMap::new();
    for name in unfinished {
        let one: Vec<&str> = [name.as_str(), "--exact"]
            .into_iter()
            .chain(ignored)
            .collect();
        let (status, one) = logged(&one, &selected)?;
        let (verdict, died) = match one.get(name) {
            Some(Verdict::Failed) => (Verdict::Failed, status.code() != Some(101)),
            Some(verdict) if status.success() => (*verdict, false),
            _ => (Verdict::Failed, true),
        };
        // A test that only fails is not what ended the process, and may be listed.
        explained |= died;
        alone.insert(name.clone(), verdict);
    }
    verdicts.extend(alone);
    let mut text = String::new();
    if !explained {
        text += &format!("{PROBLEM}\tended with {status}, which none of its tests explains\n");
    }
    if !args.is_empty() {
        for name in listed_tests(exe, &[])? {
            verdicts.entry(name).or_insert(Verdict::Filtered);
        }
    }
    for (name, verdict) in &verdicts {
        text += &format!("{}\t{name}\n", verdict.name());
    }
    write(&record.result, &text)
}

fn listed_tests(exe: &str, args: &[&str]) -> Result<BTreeSet<String>> {
    let list = [args, &["--list", "--format", "terse"]].concat();
    let text = output(Command::new(exe).args(list), &format!("{exe} --list"))?;
    let names = text
        .lines()
        .filter_map(|l| l.strip_suffix(": test").or(l.strip_suffix(": benchmark")));
    Ok(names.map(str::to_owned).collect())
}

/// The verdicts in a libtest log: `<verdict> <name>` for each test, where the verdict of a
/// `should_panic` test can hold a message of several lines.
fn log_verdicts(text: &str, names: &BTreeSet<String>) -> BTreeMap<String, Verdict> {
    let mut verdicts = BTreeMap::new();
    let mut open = None;
    for line in text.lines() {
        let verdict = *open.get_or_insert(if line.starts_with("ok ") {
            Verdict::Passed
        } else if line.starts_with("ignored") {
            Verdict::Ignored
        } else {
            Verdict::Failed
        });
        let name = line.rsplit(' ').next().unwrap_or_default();
        if names.contains(name) {
            verdicts.insert(name.to_owned(), verdict);
            open = None;
        }
    }
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &str = "x86_64-unknown-linux-gnu";
    const WINDOWS: &str = "x86_64-pc-windows-msvc";

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn id(target: &str, name: Option<&str>) -> TestId {
        TestId {
            package: "p".to_owned(),
            target: target.to_owned(),
            name: name.map(str::to_owned),
        }
    }

    /// `p` with the library tests `bad`, `good`, `skipped` and `other`, and a failing process.
    fn sample(triple: &str) -> Run {
        let target = |t: &str| ("p".to_owned(), t.to_owned());
        Run {
            triple: triple.to_owned(),
            ran: BTreeSet::from(["lib", "test custom"].map(target)),
            known: BTreeSet::from(["lib", "test custom", "test gated"].map(target)),
            verdicts: BTreeMap::from([
                (id("lib", Some("bad")), Verdict::Failed),
                (id("lib", Some("good")), Verdict::Passed),
                (id("lib", Some("skipped")), Verdict::Ignored),
                (id("lib", Some("other")), Verdict::Filtered),
                (id("test custom", None), Verdict::Failed),
            ]),
            ..Default::default()
        }
    }

    const LISTED: &str = r#"
        [[test]]
        unit = "U"
        package = "p"
        target = "lib"
        name = "bad"
        [[test]]
        unit = "U"
        package = "p"
        target = "test custom"
    "#;

    fn entry(fields: &str) -> String {
        format!("[[test]]\nunit = \"U\"\npackage = \"p\"\n{fields}\n")
    }

    fn check(ledger: &str, run: &Run) -> Report {
        compare(&Ledger::parse(ledger).unwrap().tests, run)
    }

    #[test]
    fn listed_failures_pass() {
        let report = check(LISTED, &sample(LINUX));
        assert_eq!(report.problems, Vec::<String>::new());
        assert_eq!(report.pending.len(), 2);
        assert!(report.result("test").is_ok());
    }

    #[test]
    fn unlisted_failures_fail_with_an_entry_to_paste() {
        let run = sample(LINUX);
        let report = check("", &run);
        assert_eq!(
            report.problems,
            [
                "p lib bad fails and is not listed",
                "p test custom fails and is not listed"
            ]
        );
        assert!(report.result("test").is_err());
        let pasted = report.missing.concat();
        assert!(Ledger::parse(&pasted).unwrap_err().contains("unit"));
        let pasted = pasted.replace("unit = \"\"", "unit = \"U\"");
        assert!(check(&pasted, &run).result("test").is_ok());
    }

    #[test]
    fn listed_tests_that_cannot_fail_fail_the_run() {
        for (fields, expected) in [
            ("target = \"lib\"\nname = \"good\"", "delete its entry"),
            ("target = \"lib\"\nname = \"skipped\"", "ignored"),
            ("target = \"lib\"\nname = \"renamed\"", "no such test"),
            ("target = \"lib\"", "names its tests"),
            ("target = \"test custom\"\nname = \"x\"", "no such test"),
            ("target = \"test typo\"", "no such target"),
        ] {
            let report = check(&(LISTED.to_owned() + &entry(fields)), &sample(LINUX));
            assert_eq!(report.problems.len(), 1, "{fields}: {:?}", report.problems);
            assert!(report.problems[0].contains(expected), "{report:?}");
            assert_eq!(report.pending.len(), 2);
        }
    }

    #[test]
    fn entries_outside_the_run_are_left_alone() {
        let gated = entry("target = \"test gated\"");
        let filtered = entry("target = \"lib\"\nname = \"other\"");
        let report = check(&[LISTED, &gated, &filtered].concat(), &sample(LINUX));
        assert_eq!(report.problems, Vec::<String>::new());
        assert_eq!(report.outside, 2);
    }

    #[test]
    fn entries_hold_only_on_their_platforms() {
        let only = |triple: &str| {
            let platforms = format!("platforms = [\"{triple}\"]");
            entry(&format!("target = \"lib\"\nname = \"bad\"\n{platforms}"))
                + &entry(&format!("target = \"test custom\"\n{platforms}"))
        };
        assert!(check(&only(WINDOWS), &sample(WINDOWS)).problems.is_empty());
        let report = check(&only(WINDOWS), &sample(LINUX));
        assert_eq!(report.problems.len(), 2);
        assert!(report.problems[0].contains("not listed"));

        let mut passing = sample(LINUX);
        for verdict in passing.verdicts.values_mut() {
            *verdict = Verdict::Passed;
        }
        assert!(check(&only(WINDOWS), &passing).problems.is_empty());
        assert_eq!(check(&only(LINUX), &passing).problems.len(), 2);
    }

    #[test]
    fn entries_hold_only_for_their_features() {
        let scoped =
            |features: &str| LISTED.replace("unit", &format!("features = {features}\nunit"));
        let plain = sample(LINUX);
        let mut parity = sample(LINUX);
        parity.features = strings(&["a/parity", "b/parity"]).into_iter().collect();
        let both = scoped(r#"["b/parity", "a/parity"]"#);
        assert!(check(&both, &parity).problems.is_empty());
        assert_eq!(check(&both, &plain).problems.len(), 2);
        assert!(check(&scoped("[]"), &plain).problems.is_empty());
        assert_eq!(check(&scoped("[]"), &parity).problems.len(), 2);
        assert_eq!(check(&scoped("[\"a/parity\"]"), &parity).problems.len(), 2);
    }

    #[test]
    fn features_are_read_however_cargo_takes_them() {
        for args in [
            &["--features", "a"][..],
            &["--features=a"],
            &["-F", "a"],
            &["-F=a"],
            &["-Fa"],
        ] {
            assert_eq!(option_values(&strings(args), &["--features", "-F"]), ["a"]);
        }
        assert!(option_values(&strings(&["--features-x"]), &["--features", "-F"]).is_empty());
    }

    #[test]
    fn a_failure_no_test_explains_cannot_be_listed() {
        let mut run = sample(LINUX);
        run.problems.push("p lib died".to_owned());
        let report = check(LISTED, &run);
        assert_eq!(report.problems, ["p lib died"]);
        assert!(report.result("test").is_err());
    }

    #[test]
    fn malformed_ledgers_are_refused() {
        let good = "target = \"lib\"\nname = \"x\"";
        let twice = entry(good) + &entry(&format!("{good}\nplatforms = [\"{LINUX}\"]"));
        for (text, expected) in [
            ("[[tests]]\nunit = \"U\"".to_owned(), "unknown section"),
            ("test = 1".to_owned(), "not an array"),
            ("[[test]".to_owned(), "TOML parse error"),
            (entry("target = \"lib\"\nnmae = \"x\""), "unknown key nmae"),
            (entry(""), "no target"),
            (entry("target = \"vectors\""), "is not \"lib\""),
            (entry("target = \"lib\"\nname = \"\""), "name is not"),
            (entry(good).replace("\"U\"", "\" \""), "unit is not"),
            (entry(&format!("{good}\nplatforms = []")), "is empty"),
            (
                entry(&format!("{good}\nplatforms = [\"windows\"]")),
                "is not one of",
            ),
            (entry(&format!("{good}\nfeatures = \"x\"")), "not an array"),
            (twice, "listed twice"),
        ] {
            let error = Ledger::parse(&text).unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
        let apart = entry(&format!("{good}\nplatforms = [\"{WINDOWS}\"]"))
            + &entry(&format!("{good}\nplatforms = [\"{LINUX}\"]"));
        assert_eq!(Ledger::parse(&apart).unwrap().tests.len(), 2);
    }

    #[test]
    fn the_platforms_are_those_of_ci() {
        let ci = workspace_root().join(".github/workflows/ci.yml");
        let ci = fs::read_to_string(ci).unwrap();
        let targets: BTreeSet<&str> = ci
            .split("\"target\":\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        assert_eq!(targets, BTreeSet::from(TRIPLES));
    }

    #[test]
    fn a_missing_ledger_is_no_ledger() {
        let missing = std::env::temp_dir().join("asrs-no-such-ledger.toml");
        assert!(Ledger::load(&missing).unwrap().is_none());
        assert!(Ledger::load(&std::env::temp_dir()).is_err());
    }

    #[test]
    fn the_ledger_option_is_taken_from_before_the_test_arguments() {
        let take = |args: &[&str]| take_option(&strings(args));
        let (path, rest) = take(&["-p", "x", "--ledger", "l.toml", "--", "--ledger"]).unwrap();
        assert_eq!(path, Some(PathBuf::from("l.toml")));
        assert_eq!(rest, ["-p", "x", "--", "--ledger"]);
        assert_eq!(take(&["--ledger=l"]).unwrap().0, Some(PathBuf::from("l")));
        assert_eq!(take(&["--workspace"]).unwrap().0, None);
        assert!(take(&["--ledger"]).is_err());
        assert!(take(&["--ledger", "--workspace"]).is_err());
        assert!(take(&["--ledger", "a", "--ledger", "b"]).is_err());
    }

    const SHOTS: &str = r#"
        [[capture]]
        unit = "S"
        suite = "pixel"
        scenario = "hub"
        platform = "linux"
        scale = 2
        theme = "dark"
        capture = "launch"
    "#;

    fn shot(scenario: &str, scale: u32, capture: Option<&str>) -> Shot {
        Shot {
            scenario: scenario.to_owned(),
            scale: Some(scale),
            theme: Some("dark".to_owned()),
            capture: capture.map(str::to_owned),
        }
    }

    fn check_shots(ledger: &str, results: &[(Shot, bool)], fonts: Option<&str>) -> Result<Report> {
        let captures = Captures {
            suite: "pixel",
            platform: "linux",
            results,
            covers: &|shot| results.iter().any(|(s, _)| s.same_variant(shot)),
            exists: &|shot| shot.scenario != "typo",
        };
        compare_captures(&Ledger::parse(ledger).unwrap().captures, &captures, fonts)
    }

    #[test]
    fn captures_are_held_to_the_ledger_both_ways() {
        let launch = |pass| (shot("hub", 2, Some("launch")), pass);
        let files = (shot("hub", 2, Some("files")), true);
        let problems = |ledger: &str, results: &[(Shot, bool)]| {
            check_shots(ledger, results, None).unwrap().problems
        };
        assert!(problems(SHOTS, &[launch(false), files.clone()]).is_empty());
        let passing = problems(SHOTS, &[launch(true), files.clone()]);
        assert!(passing[0].contains("delete its entry"), "{passing:?}");
        let gone = problems(SHOTS, std::slice::from_ref(&files));
        assert!(gone[0].contains("no such capture"), "{gone:?}");
        assert!(problems(SHOTS, &[(shot("hub", 1, None), true)]).is_empty());
        let typo = problems(&SHOTS.replace("hub", "typo"), &[files]);
        assert!(typo[0].contains("no such scenario"), "{typo:?}");

        let failing = [launch(false), (shot("hub", 2, None), false)];
        let report = check_shots("", &failing, None).unwrap();
        assert_eq!(report.problems.len(), 2);
        let pasted = report.missing.concat().replace("\"\"", "\"S\"");
        assert!(problems(&pasted, &failing).is_empty(), "{pasted}");
    }

    #[test]
    fn capture_entries_hold_on_their_platform_and_font_profile() {
        let failing = [(shot("hub", 2, Some("launch")), false)];
        let check = |ledger: &str, fonts| check_shots(ledger, &failing, fonts);
        let elsewhere = SHOTS.replace("linux", "macos");
        assert_eq!(check(&elsewhere, None).unwrap().problems.len(), 1);
        let stock = SHOTS.replace("scale", "fonts = \"stock\"\nscale");
        assert!(check(&stock, Some("stock")).unwrap().problems.is_empty());
        assert_eq!(check(&stock, Some("gray")).unwrap().problems.len(), 1);
        assert!(check(&stock, None).unwrap_err().contains("FONTCONFIG_FILE"));
        assert!(check(&stock, Some("fonts")).is_err());
    }

    #[test]
    fn malformed_captures_are_refused() {
        for (from, to, expected) in [
            ("\"pixel\"", "\"pixels\"", "is not one of"),
            ("\"linux\"", "\"darwin\"", "is not one of"),
            ("scale = 2", "scale = 3", "not 1 or 2"),
            ("scale = 2", "", "need scale"),
            ("theme = \"dark\"", "", "need theme"),
            ("\"pixel\"", "\"ui\"", "have no theme"),
            ("\"pixel\"", "\"canvas\"", "have no scale"),
            ("unit = \"S\"", "", "no unit"),
            ("scenario = \"hub\"", "", "no scenario"),
            ("\"linux\"", "\"macos\"\nfonts = \"gray\"", "no font"),
        ] {
            let error = Ledger::parse(&SHOTS.replace(from, to)).unwrap_err();
            assert!(error.contains(expected), "{to}: {error}");
        }
        assert!(Ledger::parse(&SHOTS.repeat(2)).is_err());
    }

    /// Not a test of its own: the runner `cargo_test_is_recorded` gives cargo.
    #[test]
    fn recorder() {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == RECORD) {
            record(&args[i + 1..]).unwrap();
        }
    }

    const MANIFEST: &str = r#"
        [package]
        name = "p"
        version = "0.0.0"
        edition = "2024"
        [workspace]
        [features]
        gated = []
        [[test]]
        name = "custom"
        harness = false
        [[test]]
        name = "gated"
        required-features = ["gated"]
    "#;
    const LIB: &str = r#"
        #[cfg_attr(feature = "gated", doc = "```\npanic!()\n```")]
        pub fn documented() {}
        #[test] fn good() {}
        #[test] fn bad() { panic!("on purpose") }
        #[test] #[ignore = "a reason"] fn skipped() {}
        #[test] #[should_panic(expected = "one")] fn wrong_panic() { panic!("two\nlines") }
    "#;
    const ABORTS: &str = r#"
        #[test] fn aborts() { std::process::abort() }
        #[test] fn slow() { std::thread::sleep(std::time::Duration::from_millis(300)) }
        #[test] #[ignore] fn unfinished() { panic!() }
    "#;
    const COMPANY: &str = r#"
        use std::{sync::atomic::{AtomicBool, Ordering::SeqCst}, thread::sleep, time::Duration};
        static FAILING: AtomicBool = AtomicBool::new(false);
        #[test] fn fails() {
            FAILING.store(true, SeqCst);
            sleep(Duration::from_secs(1));
            panic!()
        }
        #[test] fn aborts_in_company() {
            sleep(Duration::from_millis(300));
            if FAILING.load(SeqCst) { std::process::abort() }
        }
    "#;
    const EXITS: &str = "#[test] fn leaves() { std::process::exit(0) }";

    #[test]
    fn cargo_test_is_recorded() {
        let dir = std::env::temp_dir().join(format!("asrs ledger e2e-{}", std::process::id()));
        let dir = TempDir(dir);
        for (file, text) in [
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", LIB),
            ("tests/custom.rs", "fn main() { std::process::exit(3) }"),
            ("tests/gated.rs", "#[test] fn inside() { panic!() }"),
            ("tests/aborts.rs", ABORTS),
            ("tests/exits.rs", EXITS),
            ("tests/company.rs", COMPANY),
        ] {
            let path = dir.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let exe = std::env::current_exe().unwrap().display().to_string();
        let recorder = strings(&[&exe, "--exact", "ledger::tests::recorder", RECORD]);
        let target = dir.0.join("target").display().to_string();
        let run = |args: &[&str]| {
            let args = [&["--target-dir", &target], args].concat();
            collect(&dir.0, &recorder, &strings(&args)).unwrap()
        };
        let failing = [
            id("lib", Some("bad")),
            id("lib", Some("wrong_panic")),
            id("test aborts", Some("aborts")),
            id("test company", Some("fails")),
            id("test custom", None),
            id("test exits", Some("leaves")),
        ];

        let plain = run(&["--", "--test-threads", "2"]);
        assert_eq!(plain.problems.len(), 1, "{:?}", plain.problems);
        assert!(plain.problems[0].starts_with("p test company ended with"));
        let failed = plain
            .verdicts
            .iter()
            .filter(|(_, v)| **v == Verdict::Failed);
        assert!(failed.map(|(id, _)| id).eq(&failing), "{plain:?}");
        assert_eq!(plain.verdicts[&id("lib", Some("good"))], Verdict::Passed);
        assert_eq!(
            plain.verdicts[&id("lib", Some("skipped"))],
            Verdict::Ignored
        );
        assert_eq!(
            plain.verdicts[&id("test aborts", Some("slow"))],
            Verdict::Passed
        );
        assert_eq!(
            plain.verdicts[&id("test aborts", Some("unfinished"))],
            Verdict::Ignored
        );
        let gated = ("p".to_owned(), "test gated".to_owned());
        assert!(plain.known.contains(&gated) && !plain.ran.contains(&gated));

        let filtered = run(&["--lib", "good"]);
        assert_eq!(filtered.verdicts[&id("lib", Some("good"))], Verdict::Passed);
        assert_eq!(
            filtered.verdicts[&id("lib", Some("bad"))],
            Verdict::Filtered
        );
        assert_eq!(filtered.ran.len(), 1);

        let gated = run(&["--features", "gated"]);
        assert_eq!(gated.features, BTreeSet::from(["gated".to_owned()]));
        let inside = id("test gated", Some("inside"));
        assert_eq!(gated.verdicts[&inside], Verdict::Failed);
        let doctest = gated.problems.iter().any(|p| p.contains("doctest"));
        assert!(doctest, "{:?}", gated.problems);
    }
}
