//! `parity/pin.toml`: the upstream commit asrs is a port of, and what that commit builds with.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use asrs_model::build_constants;
use asrs_parity::cache;
use asrs_parity::json::{self, Json};

use crate::{Result, workspace_root};

const PIN_FILE: &str = "parity/pin.toml";
const REFERENCE: &str = "reference/AdvantageScope";
const UPSTREAM_REPO: &str = "https://github.com/Mechanical-Advantage/AdvantageScope.git";
const EMSCRIPTEN_VERSION: &str = "const EMSCRIPTEN_VERSION = ";

const USAGE: &str = "usage: cargo xtask pin [--check | --github-env]

Prints the pin in parity/pin.toml. --check fails unless upstream's files at the pinned commit give
the same versions and reference/AdvantageScope is an unmodified checkout of it. --github-env adds UPSTREAM_COMMIT, UPSTREAM_VERSION, UPSTREAM_ELECTRON and
UPSTREAM_EMSDK to the file $GITHUB_ENV names, for the later steps of a CI job.";

const REPIN_USAGE: &str = "usage: cargo xtask oracle repin <commit> [--dry-run]";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pin {
    pub(crate) commit: String,
    /// `version` in upstream's package.json.
    pub(crate) version: String,
    pub(crate) electron: String,
    pub(crate) emsdk: String,
}

impl fmt::Display for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "commit    {}", self.commit)?;
        writeln!(f, "version   {}", self.version)?;
        writeln!(f, "Electron  {}", self.electron)?;
        write!(f, "emsdk     {}", self.emsdk)
    }
}

impl Pin {
    pub(crate) fn load(root: &Path) -> Result<Pin> {
        let path = root.join(PIN_FILE);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Pin::parse(&text)
    }

    fn parse(text: &str) -> Result<Pin> {
        let mut table: toml::Table = text.parse().map_err(|e| format!("{PIN_FILE}: {e}"))?;
        let mut take = |key: &str| match table.remove(key) {
            Some(toml::Value::String(value)) => Ok(value),
            Some(_) => Err(format!("{PIN_FILE}: {key} is not a string")),
            None => Err(format!("{PIN_FILE}: no {key}")),
        };
        let pin = Pin {
            commit: take("commit")?,
            version: take("version")?,
            electron: take("electron")?,
            emsdk: take("emsdk")?,
        };
        if let Some(key) = table.keys().next() {
            return Err(format!("{PIN_FILE}: unknown key {key:?}"));
        }
        pin.validate().map_err(|e| format!("{PIN_FILE}: {e}"))?;
        Ok(pin)
    }

    fn validate(&self) -> Result {
        if self.commit.len() != 40 || !is_lower_hex(&self.commit) {
            return Err(format!(
                "the commit {:?} is not 40 lowercase hex digits",
                self.commit
            ));
        }
        for (name, version) in [
            ("version", &self.version),
            ("electron", &self.electron),
            ("emsdk", &self.emsdk),
        ] {
            if !is_version(version) {
                return Err(format!("{name} {version:?} is not a version"));
            }
        }
        Ok(())
    }

    /// The pin upstream's own files at `commit` give.
    fn from_upstream(repository: &Path, commit: &str) -> Result<Pin> {
        let commit = resolve(repository, commit)?;
        let show = |file: &str| git(repository, &["show", &format!("{commit}:{file}")]);
        let json = |file: &str| {
            json::parse(&show(file)?).map_err(|e| format!("upstream {commit}: {file}: {e}"))
        };
        let string = |file: &str, path: &[&str]| -> Result<String> {
            let json = json(file)?;
            path.iter()
                .try_fold(&json, |value, key| value.get(key))
                .and_then(Json::as_str)
                .map(|s| s.to_string_lossy())
                .ok_or_else(|| format!("upstream {commit}: {file} has no {}", path.join(" > ")))
        };
        let pin = Pin {
            version: string("package.json", &["version"])?,
            electron: string(
                "package-lock.json",
                &["packages", "node_modules/electron", "version"],
            )?,
            emsdk: emscripten_version(&show("wasmCompile.mjs")?)
                .map_err(|e| format!("upstream {commit}: wasmCompile.mjs {e}"))?,
            commit,
        };
        pin.validate()
            .map_err(|e| format!("upstream {}: {e}", pin.commit))?;
        Ok(pin)
    }

    fn to_toml(&self) -> String {
        format!(
            "# The upstream AdvantageScope commit asrs is a port of, and what that commit builds with.\n\
             # Move it with `cargo xtask oracle repin <commit>`.\n\
             commit = \"{}\"\nversion = \"{}\"\nelectron = \"{}\"\nemsdk = \"{}\"\n",
            self.commit, self.version, self.electron, self.emsdk
        )
    }

    fn github_env(&self) -> String {
        format!(
            "UPSTREAM_COMMIT={}\nUPSTREAM_VERSION={}\nUPSTREAM_ELECTRON={}\nUPSTREAM_EMSDK={}\n",
            self.commit, self.version, self.electron, self.emsdk
        )
    }
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_version(text: &str) -> bool {
    let (numbers, pre_release) = match text.split_once('-') {
        Some((numbers, pre_release)) => (numbers, Some(pre_release)),
        None => (text, None),
    };
    let numbers: Vec<&str> = numbers.split('.').collect();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && pre_release.is_none_or(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        })
}

fn emscripten_version(script: &str) -> Result<String> {
    let mut values = script
        .lines()
        .filter_map(|line| line.trim().strip_prefix(EMSCRIPTEN_VERSION));
    match (values.next(), values.next()) {
        (Some(value), None) => value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix("\";"))
            .map(str::to_owned)
            .ok_or_else(|| format!("sets EMSCRIPTEN_VERSION to {value}, not a string")),
        (None, _) => Err("does not set EMSCRIPTEN_VERSION".to_owned()),
        (Some(_), Some(_)) => Err("sets EMSCRIPTEN_VERSION more than once".to_owned()),
    }
}

pub fn run(args: &[String]) -> Result {
    let root = workspace_root();
    let pin = Pin::load(&root)?;
    match args {
        [] => println!("{pin}"),
        [flag] if flag == "--check" => {
            check(&root, &pin)?;
            eprintln!("{PIN_FILE} is what upstream has at {}", pin.commit);
        }
        [flag] if flag == "--github-env" => {
            let file = std::env::var_os("GITHUB_ENV")
                .ok_or("pin --github-env: GITHUB_ENV is not set; it only works in a CI step")?;
            append_github_env(&pin, Path::new(&file))?;
            println!("{pin}");
        }
        _ => return Err(USAGE.to_owned()),
    }
    Ok(())
}

fn append_github_env(pin: &Pin, file: &Path) -> Result {
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
        .and_then(|mut f| f.write_all(pin.github_env().as_bytes()))
        .map_err(|e| format!("{}: {e}", file.display()))
}

fn check(root: &Path, pin: &Pin) -> Result {
    let upstream = Pin::from_upstream(&upstream_repository(root)?, &pin.commit)?;
    if *pin != upstream {
        return Err(format!(
            "{PIN_FILE} does not match upstream; run `cargo xtask oracle repin {}`\n\n{PIN_FILE}:\n{pin}\n\nupstream:\n{upstream}",
            pin.commit
        ));
    }
    if build_constants::VERSION != pin.version {
        return Err(format!(
            "asrs-model was built with the upstream version {}, but {PIN_FILE} has {}",
            build_constants::VERSION,
            pin.version
        ));
    }
    check_checkout(&root.join(REFERENCE), &pin.commit)
}

pub(crate) fn repin(args: &[String]) -> Result {
    let (flags, commits): (Vec<&String>, Vec<&String>) =
        args.iter().partition(|a| a.starts_with('-'));
    let dry_run = match flags[..] {
        [] => false,
        [flag] if flag == "--dry-run" => true,
        _ => return Err(REPIN_USAGE.to_owned()),
    };
    let [commit] = commits[..] else {
        return Err(REPIN_USAGE.to_owned());
    };
    repin_to(&workspace_root(), commit, dry_run)
}

fn repin_to(root: &Path, commit: &str, dry_run: bool) -> Result {
    let new = Pin::from_upstream(&upstream_repository(root)?, commit)?;
    println!("{new}");
    if Pin::load(root).is_ok_and(|old| old == new) {
        eprintln!("{PIN_FILE} already has this pin");
        return Ok(());
    }
    if dry_run {
        eprintln!("dry run: {PIN_FILE} is not written");
        return Ok(());
    }
    let path = root.join(PIN_FILE);
    fs::write(&path, new.to_toml()).map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!(
        "wrote {PIN_FILE}; next, `cargo xtask oracle reference` checks the commit out in {REFERENCE}"
    );
    Ok(())
}

/// Puts the pinned commit in this checkout's `reference/AdvantageScope`. A checkout that has none,
/// or a link to another's, gets its own worktree of that clone, so checkouts with different pins
/// can build side by side.
pub(crate) fn reference(root: &Path, pin: &Pin) -> Result {
    let dir = root.join(REFERENCE);
    if check_checkout(&dir, &pin.commit).is_ok() && !dir.is_symlink() {
        eprintln!("{} is at {}", dir.display(), pin.commit);
        return Ok(());
    }
    let repository = upstream_repository(root)?;
    resolve(&repository, &pin.commit)?;
    if dir.is_symlink() || !dir.exists() {
        let repository = fs::canonicalize(&repository)
            .map(git_path)
            .map_err(|e| format!("{}: {e}", repository.display()))?;
        if dir.is_symlink() {
            fs::remove_file(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let path = dir
            .to_str()
            .ok_or_else(|| format!("{} is not UTF-8", dir.display()))?;
        // --force reuses the path of a worktree that was deleted without `git worktree remove`.
        git(
            &repository,
            &["worktree", "add", "--force", "--detach", path, &pin.commit],
        )?;
    } else if !is_checkout(&dir) {
        return Err(format!(
            "{} is not a git checkout; move it away first",
            dir.display()
        ));
    } else {
        check_unmodified(&dir)?;
        git(&dir, &["checkout", "--quiet", "--detach", &pin.commit])?;
    }
    check_checkout(&dir, &pin.commit)?;
    eprintln!("{} is now at {}", dir.display(), pin.commit);
    Ok(())
}

pub(crate) fn check_checkout(dir: &Path, commit: &str) -> Result {
    if !is_checkout(dir) {
        return Err(format!(
            "no upstream checkout at {}; run `cargo xtask oracle reference`",
            dir.display()
        ));
    }
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let head = head.trim();
    if head != commit {
        return Err(format!(
            "{} is at {head}, but {PIN_FILE} pins {commit}; run `cargo xtask oracle reference`",
            dir.display()
        ));
    }
    check_unmodified(dir)
}

fn check_unmodified(dir: &Path) -> Result {
    let dirty = git(dir, &["status", "--porcelain", "--untracked-files=no"])?;
    if dirty.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} has local modifications; upstream must be unmodified:\n{}",
            dir.display(),
            dirty.trim_end()
        ))
    }
}

/// Without its own `.git`, git would answer for the asrs checkout around the directory.
fn is_checkout(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// An upstream checkout to read commits from: this checkout's, or the main checkout's when this
/// is a linked worktree without one.
fn upstream_repository(root: &Path) -> Result<PathBuf> {
    [Some(root.to_path_buf()), cache::main_checkout(root)]
        .into_iter()
        .flatten()
        .map(|checkout| git_path(checkout).join(REFERENCE))
        .find(|dir| is_checkout(dir))
        .ok_or_else(|| {
            format!(
                "no upstream checkout at {dir}; create it with\n  git clone {UPSTREAM_REPO} {dir}\n  cargo xtask oracle reference",
                dir = root.join(REFERENCE).display()
            )
        })
}

/// `fs::canonicalize` returns `\\?\C:\...` on Windows, which git does not take as a directory.
fn git_path(path: PathBuf) -> PathBuf {
    path.to_str()
        .and_then(|p| p.strip_prefix(r"\\?\"))
        .filter(|p| p.as_bytes().get(1) == Some(&b':'))
        .map(PathBuf::from)
        .unwrap_or(path)
}

fn resolve(repository: &Path, commit: &str) -> Result<String> {
    if commit.len() < 7 || !is_lower_hex(commit) {
        return Err(format!(
            "{commit:?} is not a commit hash (7 to 40 lowercase hex digits)"
        ));
    }
    git(
        repository,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )
    .map(|full| full.trim().to_owned())
    .map_err(|e| {
        format!(
            "{e}\nif {commit} is new upstream, run `git -C {} fetch origin` first",
            repository.display()
        )
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("running git: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("git {}: {e}", args.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("asrs-pin-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("parity")).unwrap();
            Scratch(dir)
        }

        fn write(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn pin_text(&self) -> String {
            fs::read_to_string(self.0.join(PIN_FILE)).unwrap()
        }

        fn commit(&self, files: &[(&str, &str)]) -> String {
            let dir = self.0.join(REFERENCE);
            if !dir.exists() {
                fs::create_dir_all(&dir).unwrap();
                git(&dir, &["init", "--quiet"]).unwrap();
            }
            for (file, text) in files {
                fs::write(dir.join(file), text).unwrap();
            }
            git(&dir, &["add", "--all"]).unwrap();
            let commit = "-c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false \
                          commit --quiet --allow-empty --message m";
            git(&dir, &commit.split_whitespace().collect::<Vec<_>>()).unwrap();
            head(&dir)
        }

        fn upstream(&self, version: &str, electron: &str, emsdk: &str) -> Pin {
            let commit = self.commit(&[
                ("package.json", &package(version)),
                ("package-lock.json", &lock(electron)),
                ("wasmCompile.mjs", &wasm(emsdk)),
            ]);
            Pin {
                commit,
                version: version.to_owned(),
                electron: electron.to_owned(),
                emsdk: emsdk.to_owned(),
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn head(dir: &Path) -> String {
        git(dir, &["rev-parse", "HEAD"]).unwrap().trim().to_owned()
    }

    fn package(version: &str) -> String {
        format!(r#"{{"version":"{version}","devDependencies":{{"electron":"^39.0.0"}}}}"#)
    }

    fn lock(electron: &str) -> String {
        format!(
            r#"{{"version":"0.0.1","packages":{{"":{{}},"node_modules/electron":{{"version":"{electron}"}}}}}}"#
        )
    }

    fn wasm(emsdk: &str) -> String {
        format!("import fs from \"fs\";\n\nconst EMSCRIPTEN_VERSION = \"{emsdk}\";\n")
    }

    #[test]
    fn the_committed_pin_is_canonical_and_built_into_asrs_model() {
        let pin = Pin::load(&workspace_root()).unwrap();
        let text = fs::read_to_string(workspace_root().join(PIN_FILE)).unwrap();
        assert_eq!(text.replace("\r\n", "\n"), pin.to_toml());
        assert_eq!(build_constants::VERSION, pin.version);
    }

    #[test]
    fn malformed_pins_are_refused() {
        let good = Pin {
            commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            version: "27.0.0-beta-1".to_owned(),
            electron: "45.4.1".to_owned(),
            emsdk: "7.0.1".to_owned(),
        };
        let text = good.to_toml();
        assert_eq!(Pin::parse(&text), Ok(good));
        for (from, to, message) in [
            ("emsdk = \"7.0.1\"\n", "", "no emsdk"),
            ("\"7.0.1\"", "7", "emsdk is not a string"),
            ("emsdk", "node = \"24\"\nemsdk", "unknown key \"node\""),
            ("01234567\"", "\"", "40 lowercase hex"),
            ("abcdef", "ABCDEF", "40 lowercase hex"),
            ("45.4.1", "^45.4.1", "electron \"^45.4.1\" is not a version"),
            ("45.4.1", "45.4", "electron \"45.4\" is not a version"),
            ("beta-1", "beta-1\\nPATH=x", "is not a version"),
            ("commit =", "<<<<<<< HEAD\ncommit =", "parity/pin.toml:"),
        ] {
            let error = Pin::parse(&text.replacen(from, to, 1)).unwrap_err();
            assert!(error.contains(message), "{to:?}: {error}");
        }
    }

    #[test]
    fn repin_reads_the_commit_and_not_the_checked_out_files() {
        let scratch = Scratch::new("repin");
        let old = scratch.upstream("27.0.0-alpha-6", "39.2.7", "4.0.12");
        let new = scratch.upstream("27.0.0-beta-1", "45.4.1", "7.0.1");
        scratch.write("reference/AdvantageScope/package.json", "edited");

        repin_to(&scratch.0, &old.commit[..8], false).unwrap();
        assert_eq!(scratch.pin_text(), old.to_toml());

        repin_to(&scratch.0, &new.commit[..8], true).unwrap();
        assert_eq!(scratch.pin_text(), old.to_toml(), "a dry run writes");

        let reformatted = format!("# by hand\n{}", old.to_toml());
        scratch.write(PIN_FILE, &reformatted);
        repin_to(&scratch.0, &old.commit, false).unwrap();
        assert_eq!(scratch.pin_text(), reformatted, "an unchanged pin writes");

        repin_to(&scratch.0, &new.commit, false).unwrap();
        assert_eq!(Pin::load(&scratch.0), Ok(new));
    }

    #[test]
    fn repin_refuses_a_commit_it_cannot_read() {
        let scratch = Scratch::new("refuse");
        let error = repin_to(&scratch.0, "8fc5b89f", false).unwrap_err();
        assert!(error.contains("git clone"), "{error}");

        let good = scratch.upstream("27.0.0", "39.2.7", "4.0.12");
        scratch.write(PIN_FILE, &good.to_toml());
        for commit in ["main", "HEAD", "8fc5b8", "--all"] {
            let error = repin_to(&scratch.0, commit, false).unwrap_err();
            assert!(error.contains("is not a commit hash"), "{error}");
        }
        let error = repin_to(&scratch.0, &"0".repeat(40), false).unwrap_err();
        assert!(error.contains("fetch origin"), "{error}");

        for (file, text, message) in [
            ("package.json", "{}", "package.json has no version"),
            ("package.json", "{", "package.json: "),
            (
                "package-lock.json",
                r#"{"packages":{}}"#,
                "package-lock.json has no packages > node_modules/electron > version",
            ),
            (
                "wasmCompile.mjs",
                "",
                "wasmCompile.mjs does not set EMSCRIPTEN_VERSION",
            ),
            (
                "wasmCompile.mjs",
                "const EMSCRIPTEN_VERSION = process.env.EMSDK;",
                "not a string",
            ),
            ("wasmCompile.mjs", &wasm("latest"), "is not a version"),
            (
                "wasmCompile.mjs",
                &wasm("7.0.1").repeat(2),
                "more than once",
            ),
        ] {
            scratch.upstream("27.0.0", "39.2.7", "4.0.12");
            let commit = scratch.commit(&[(file, text)]);
            let error = repin_to(&scratch.0, &commit, false).unwrap_err();
            assert!(error.contains(message), "{file}: {error}");
        }
        assert_eq!(scratch.pin_text(), good.to_toml());
    }

    #[test]
    fn check_finds_a_hand_edited_pin() {
        let scratch = Scratch::new("check");
        let version = build_constants::VERSION;
        let good = scratch.upstream(version, "39.2.7", "4.0.12");
        check(&scratch.0, &good).unwrap();
        for edited in [
            Pin {
                version: "27.0.0".to_owned(),
                ..good.clone()
            },
            Pin {
                electron: "45.4.1".to_owned(),
                ..good.clone()
            },
            Pin {
                emsdk: "7.0.1".to_owned(),
                ..good.clone()
            },
        ] {
            let error = check(&scratch.0, &edited).unwrap_err();
            assert!(error.contains("does not match upstream"), "{error}");
        }
        let other = scratch.upstream("1.0.0", "39.2.7", "4.0.12");
        let error = check(&scratch.0, &other).unwrap_err();
        assert!(error.contains("asrs-model was built with"), "{error}");
    }

    #[test]
    fn check_finds_a_reference_that_is_not_at_the_pin() {
        let scratch = Scratch::new("check-reference");
        let pin = scratch.upstream(build_constants::VERSION, "39.2.7", "4.0.12");
        check(&scratch.0, &pin).unwrap();

        scratch.write("reference/AdvantageScope/package.json", "edited");
        let error = check(&scratch.0, &pin).unwrap_err();
        assert!(error.contains("local modifications"), "{error}");

        let other = scratch.commit(&[("package.json", "{}")]);
        let error = check(&scratch.0, &pin).unwrap_err();
        assert!(error.contains(&format!("is at {other}")), "{error}");

        let main = Scratch::new("check-main");
        let pin = main.upstream(build_constants::VERSION, "39.2.7", "4.0.12");
        let step = linked_worktree(&main, "check-step");
        let error = check(&step.0, &pin).unwrap_err();
        assert!(error.contains("no upstream checkout at"), "{error}");
    }

    #[test]
    fn github_env_is_appended() {
        let scratch = Scratch::new("env");
        scratch.write("env", "EARLIER=1\n");
        let pin = Pin::load(&workspace_root()).unwrap();
        append_github_env(&pin, &scratch.0.join("env")).unwrap();
        let text = fs::read_to_string(scratch.0.join("env")).unwrap();
        assert_eq!(
            text,
            format!(
                "EARLIER=1\nUPSTREAM_COMMIT={}\nUPSTREAM_VERSION={}\nUPSTREAM_ELECTRON={}\nUPSTREAM_EMSDK={}\n",
                pin.commit, pin.version, pin.electron, pin.emsdk
            )
        );
    }

    #[test]
    fn reference_moves_a_clone_to_the_pin_unless_it_is_modified() {
        let scratch = Scratch::new("move");
        let old = scratch.upstream("27.0.0-alpha-6", "39.2.7", "4.0.12");
        let new = scratch.upstream("27.0.0-beta-1", "45.4.1", "7.0.1");
        let dir = scratch.0.join(REFERENCE);
        let error = check_checkout(&dir, &old.commit).unwrap_err();
        assert!(error.contains("oracle reference"), "{error}");

        scratch.write("reference/AdvantageScope/package.json", "edited");
        let error = reference(&scratch.0, &old).unwrap_err();
        assert!(error.contains("local modifications"), "{error}");
        let error = reference(&scratch.0, &new).unwrap_err();
        assert!(error.contains("local modifications"), "{error}");
        assert_eq!(head(&dir), new.commit);

        git(&dir, &["checkout", "--quiet", "package.json"]).unwrap();
        reference(&scratch.0, &old).unwrap();
        check_checkout(&dir, &old.commit).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("package.json")).unwrap(),
            package("27.0.0-alpha-6")
        );
    }

    #[test]
    fn git_gets_plain_windows_paths() {
        for (path, plain) in [
            (r"\\?\C:\asrs", r"C:\asrs"),
            (r"\\?\UNC\host\asrs", r"\\?\UNC\host\asrs"),
            ("/home/asrs", "/home/asrs"),
        ] {
            assert_eq!(git_path(PathBuf::from(path)), PathBuf::from(plain));
        }
    }

    fn linked_worktree(main: &Scratch, name: &str) -> Scratch {
        let worktree = Scratch::new(name);
        let git_dir = format!(".git/worktrees/{name}");
        main.write(&format!("{git_dir}/commondir"), "../..\n");
        worktree.write(
            ".git",
            &format!("gitdir: {}\n", main.0.join(git_dir).display()),
        );
        worktree
    }

    #[test]
    fn linked_checkouts_get_their_own_reference_at_their_own_pin() {
        let main = Scratch::new("main");
        let old = main.upstream("27.0.0-alpha-6", "39.2.7", "4.0.12");
        let new = main.upstream("27.0.0-beta-1", "45.4.1", "7.0.1");
        reference(&main.0, &old).unwrap();

        let step = linked_worktree(&main, "step");
        let dir = step.0.join(REFERENCE);
        repin_to(&step.0, &new.commit, false).unwrap();
        reference(&step.0, &new).unwrap();
        check_checkout(&dir, &new.commit).unwrap();
        check_checkout(&main.0.join(REFERENCE), &old.commit).unwrap();

        fs::remove_dir_all(&dir).unwrap();
        reference(&step.0, &new).unwrap();
        check_checkout(&dir, &new.commit).unwrap();

        fs::remove_dir_all(&dir).unwrap();
        step.write("reference/AdvantageScope/package.json", "not a checkout");
        let error = reference(&step.0, &new).unwrap_err();
        assert!(error.contains("not a git checkout"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_another_checkout_becomes_a_worktree() {
        let main = Scratch::new("link-main");
        let old = main.upstream("27.0.0-alpha-6", "39.2.7", "4.0.12");
        let new = main.upstream("27.0.0-beta-1", "45.4.1", "7.0.1");
        reference(&main.0, &old).unwrap();

        let step = linked_worktree(&main, "link-step");
        let dir = step.0.join(REFERENCE);
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(main.0.join(REFERENCE), &dir).unwrap();

        let missing = Pin {
            commit: "0".repeat(40),
            ..new.clone()
        };
        let error = reference(&step.0, &missing).unwrap_err();
        assert!(error.contains("fetch origin"), "{error}");
        assert!(
            dir.is_symlink(),
            "the link is gone though nothing replaced it"
        );

        for pin in [&old, &new] {
            reference(&step.0, pin).unwrap();
            assert!(!dir.is_symlink());
            check_checkout(&dir, &pin.commit).unwrap();
        }
        check_checkout(&main.0.join(REFERENCE), &old.commit).unwrap();
    }
}
