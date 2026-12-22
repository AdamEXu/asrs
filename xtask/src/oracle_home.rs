//! One oracle install per pin for every worktree on a machine, and the free space check.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;
use crate::oracle::{self, Paths};
use crate::pack;

pub(crate) const HOME_VARIABLE: &str = "ASRS_ORACLE_HOME";
const MIN_FREE_GIB: u64 = 8;
const KIB_PER_GIB: u64 = 1 << 20;
const CONTENTS: &str = "contents";
/// What the harness reads, apart from `node_modules` (too large to read on every run) and
/// `docs/build` (`cargo xtask docs` replaces it).
const CHECKED: &[&str] = &[
    "bundledAssets",
    "bundles",
    "getLicenses.mjs",
    "icons",
    "package-lock.json",
    "package.json",
    "rolldown.config.mjs",
    "src",
    "tsconfig.json",
    "www",
];

fn pin_name() -> String {
    format!(
        "{}-electron-{}",
        &oracle::UPSTREAM_COMMIT[..12],
        oracle::ELECTRON_VERSION
    )
}

/// The shared install this checkout uses: the one under `$ASRS_ORACLE_HOME`, or else the one an
/// earlier setup linked. `None` means the checkout keeps its own.
pub(crate) fn shared_dir(paths: &Paths) -> Result<Option<PathBuf>> {
    let home = std::env::var_os(HOME_VARIABLE)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    resolve(home.as_deref(), &paths.upstream, &pin_name())
}

fn resolve(home: Option<&Path>, upstream: &Path, pin: &str) -> Result<Option<PathBuf>> {
    if let Some(home) = home {
        if !home.is_absolute() {
            return Err(format!(
                "{HOME_VARIABLE} must be an absolute path, not {}",
                home.display()
            ));
        }
        if fs::symlink_metadata(upstream).is_ok_and(|m| !m.is_symlink()) {
            return Err(format!(
                "{} is this checkout's own install; remove it to use the shared one in {}, or unset {HOME_VARIABLE}",
                upstream.display(),
                home.display()
            ));
        }
        return Ok(Some(home.join(pin)));
    }
    let Ok(target) = fs::read_link(upstream) else {
        return Ok(None);
    };
    match target.parent() {
        Some(dir) if dir.is_absolute() && dir.file_name().is_some_and(|n| n == pin) => {
            Ok(Some(dir.to_path_buf()))
        }
        _ => Err(format!(
            "{} links to {}, which is not a shared install of the pin ({pin}); set {HOME_VARIABLE} to relink it, or remove the link",
            upstream.display(),
            target.display()
        )),
    }
}

/// Runs `build` on the shared install in `dir` unless it is already complete, then links it into
/// the checkout. Setups that share a home take turns, because they also share its downloads.
pub(crate) fn install(
    paths: &Paths,
    dir: &Path,
    force: bool,
    source: &str,
    build: impl FnOnce(&Paths) -> Result,
) -> Result {
    let shared = paths.shared(dir);
    let _lock = lock(dir.parent().expect("the pin directory is inside the home"))?;
    if !force && is_complete(&shared) {
        eprintln!("==> shared oracle {}: up to date", dir.display());
    } else {
        eprintln!("==> shared oracle {}", dir.display());
        // The sync from the reference checkout goes by size and time, so it can miss an edit.
        if dir.join(CONTENTS).is_file() && check_contents(dir).is_err() {
            eprintln!("  changed since it was set up; starting over");
            let _ = fs::remove_file(&shared.install);
            pack::clear_upstream(&shared.upstream)?;
        }
        build(&shared)?;
        let file = dir.join(CONTENTS);
        fs::write(&file, contents(&shared.upstream)?)
            .map_err(|e| format!("{}: {e}", file.display()))?;
        oracle::write_install(&shared, source)?;
    }
    link(&shared.upstream, &paths.upstream)
}

/// A worktree's own record says nothing about the install it links to, which another worktree may
/// be rebuilding, or have moved to another pin or edited.
pub(crate) fn check_linked(paths: &Paths) -> Result {
    let Ok(target) = fs::read_link(&paths.upstream) else {
        return Ok(());
    };
    let record = target.with_file_name("install.json");
    if !record.is_file() {
        return Err(format!(
            "{} is missing, so the shared oracle is incomplete; if no other worktree is setting it up, run `cargo xtask oracle setup`",
            record.display()
        ));
    }
    oracle::read_install(&record)?;
    let dir = record.parent().expect("the record is in a directory");
    if dir.join(CONTENTS).is_file() {
        check_contents(dir)?;
    }
    Ok(())
}

fn check_contents(dir: &Path) -> Result {
    let recorded = fs::read_to_string(dir.join(CONTENTS)).unwrap_or_default();
    if recorded == contents(&dir.join("upstream"))? {
        return Ok(());
    }
    Err(format!(
        "the shared oracle in {} was changed after it was set up; run `cargo xtask oracle setup` to rebuild it",
        dir.display()
    ))
}

fn contents(upstream: &Path) -> Result<String> {
    let mut files = Vec::new();
    for root in CHECKED {
        let path = upstream.join(root);
        if path.exists() {
            oracle::collect_files(upstream, &path, &mut files)?;
        }
    }
    files.retain(|f| !f.ends_with(".DS_Store"));
    files.sort();
    let mut list = String::new();
    for file in files {
        let hash = oracle::hash_bytes(&oracle::read(&upstream.join(&file))?);
        list.push_str(&format!("{hash} {file}\n"));
    }
    Ok(list)
}

fn is_complete(shared: &Paths) -> bool {
    oracle::installed(shared).is_ok()
        && shared.electron().is_ok_and(|e| e.is_file())
        && pack::BUILT
            .iter()
            .all(|f| shared.upstream.join(f).is_file())
        && check_contents(&shared.out).is_ok()
}

fn lock(home: &Path) -> Result<File> {
    let path = home.join("setup.lock");
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let file = File::create(&path).map_err(err)?;
    if file.try_lock().is_err() {
        eprintln!("waiting for another oracle setup ({})", path.display());
        file.lock().map_err(err)?;
    }
    Ok(file)
}

fn link(target: &Path, link: &Path) -> Result {
    let err = |e: std::io::Error| format!("{}: {e}", link.display());
    match fs::read_link(link) {
        Ok(existing) if existing == target => return Ok(()),
        Ok(_) => fs::remove_file(link).map_err(err)?,
        Err(_) => {}
    }
    fs::create_dir_all(link.parent().expect("the link is inside target/oracle")).map_err(err)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(err)
    }
    #[cfg(windows)]
    Err(format!("{HOME_VARIABLE} is not supported on Windows"))
}

/// Fails unless every volume that holds one of `dirs` has room for an install or a parity build.
pub(crate) fn require_free_space(dirs: &[&Path]) -> Result {
    if cfg!(windows) {
        return Ok(());
    }
    for dir in dirs {
        check_free(dir, free_kib(dir)?)?;
    }
    Ok(())
}

fn check_free(dir: &Path, free_kib: u64) -> Result {
    if free_kib >= MIN_FREE_GIB * KIB_PER_GIB {
        return Ok(());
    }
    Err(format!(
        "only {:.1} GiB free on the volume of {}; this needs at least {MIN_FREE_GIB} GiB",
        free_kib as f64 / KIB_PER_GIB as f64,
        dir.display()
    ))
}

fn free_kib(dir: &Path) -> Result<u64> {
    let dir = std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let existing = dir
        .ancestors()
        .find(|d| d.exists())
        .ok_or_else(|| format!("{}: no such volume", dir.display()))?;
    let output = Command::new("df")
        .arg("-Pk")
        .arg(existing)
        .output()
        .map_err(|e| format!("running df: {e}"))?;
    parse_df(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| format!("df reported no free space for {}", existing.display()))
}

/// The available column of `df -Pk`, found from the capacity column after it, because volume
/// names can contain spaces.
fn parse_df(output: &str) -> Option<u64> {
    let fields: Vec<&str> = output.lines().nth(1)?.split_whitespace().collect();
    let capacity = fields.iter().position(|f| f.ends_with('%'))?;
    fields.get(capacity.checked_sub(1)?)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_below_the_budget_is_refused() {
        let dir = Path::new("/x");
        assert!(check_free(dir, 8 * KIB_PER_GIB).is_ok());
        let error = check_free(dir, 8 * KIB_PER_GIB - 1).unwrap_err();
        assert!(error.contains("/x") && error.contains("8 GiB"), "{error}");
    }

    #[test]
    fn df_output_is_read_from_the_capacity_column() {
        let header = "Filesystem 1024-blocks Used Available Capacity Mounted on\n";
        let row = |r: &str| parse_df(&format!("{header}{r}\n"));
        assert_eq!(row("/dev/disk3s1 482797652 411 42 91% /Data"), Some(42));
        assert_eq!(row("map auto_home 10 3 7 30% /My Disk"), Some(7));
        assert_eq!(row("/dev/disk3s1 10 3 -7 100% /"), None);
        assert_eq!(parse_df(header), None);
    }

    #[cfg(unix)]
    #[test]
    fn free_space_of_a_directory_not_created_yet_is_its_volumes() {
        assert!(free_kib(&std::env::temp_dir().join("asrs-none/a/b")).unwrap() > 0);
        assert!(free_kib(Path::new("asrs-none/relative")).unwrap() > 0);
    }
}

#[cfg(all(test, unix))]
mod install_tests {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("asrs-oracle-home-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn checkout(&self, name: &str) -> Paths {
            Paths::new()
                .unwrap()
                .shared(&self.0.join(name).join("target/oracle"))
        }

        fn pin(&self) -> PathBuf {
            self.0.join("home").join(pin_name())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_build(shared: &Paths) -> Result {
        let electron = shared.upstream.join("node_modules/electron");
        fs::create_dir_all(electron.join("dist")).unwrap();
        fs::write(electron.join("path.txt"), "electron").unwrap();
        fs::write(electron.join("dist/electron"), "").unwrap();
        for file in pack::BUILT {
            let file = shared.upstream.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        fs::write(shared.upstream.join("package.json"), r#"{"version":"1"}"#).unwrap();
        Ok(())
    }

    fn never(_: &Paths) -> Result {
        panic!("a complete install was rebuilt")
    }

    #[test]
    fn a_second_checkout_links_the_first_ones_install() {
        let scratch = Scratch::new("reuse");
        let (a, b) = (scratch.checkout("a"), scratch.checkout("b"));
        install(&a, &scratch.pin(), false, "build", fake_build).unwrap();
        install(&b, &scratch.pin(), false, "build", never).unwrap();
        for paths in [&a, &b] {
            assert_eq!(
                fs::read_link(&paths.upstream).unwrap(),
                scratch.pin().join("upstream")
            );
            assert!(!paths.install.exists());
        }
        let rebuilt = Cell::new(false);
        install(&b, &scratch.pin(), true, "build", |shared| {
            rebuilt.set(true);
            fake_build(shared)
        })
        .unwrap();
        assert!(rebuilt.get());
    }

    #[test]
    fn a_failed_or_damaged_install_is_built_again() {
        let scratch = Scratch::new("damaged");
        let paths = scratch.checkout("a");
        let failed = install(&paths, &scratch.pin(), false, "build", |shared| {
            fake_build(shared)?;
            Err("interrupted".to_owned())
        });
        assert_eq!(failed, Err("interrupted".to_owned()));
        assert!(fs::symlink_metadata(&paths.upstream).is_err());

        let shared = paths.shared(&scratch.pin());
        assert!(!is_complete(&shared));
        install(&paths, &scratch.pin(), false, "build", fake_build).unwrap();
        assert!(is_complete(&shared));

        fs::remove_file(shared.electron().unwrap()).unwrap();
        assert!(!is_complete(&shared));
        fake_build(&shared).unwrap();
        fs::remove_file(shared.upstream.join("bundles/wpilogIndexer.wasm")).unwrap();
        assert!(!is_complete(&shared));
        fake_build(&shared).unwrap();
        let record = fs::read_to_string(&shared.install).unwrap();
        fs::write(
            &shared.install,
            record.replace(oracle::ELECTRON_VERSION, "1.0.0"),
        )
        .unwrap();
        assert!(!is_complete(&shared));
    }

    #[test]
    fn worktrees_refuse_a_shared_install_that_is_being_rebuilt() {
        let scratch = Scratch::new("rebuilding");
        let (a, b) = (scratch.checkout("a"), scratch.checkout("b"));
        for paths in [&a, &b] {
            install(paths, &scratch.pin(), false, "build", fake_build).unwrap();
            oracle::write_install(paths, "build").unwrap();
            assert!(oracle::installed(paths).is_ok());
        }
        install(&a, &scratch.pin(), true, "build", |shared| {
            fs::remove_file(&shared.install).unwrap();
            let error = oracle::installed(&b).err().unwrap();
            assert!(error.contains("incomplete"), "{error}");
            fake_build(shared)
        })
        .unwrap();
        assert!(oracle::installed(&b).is_ok());
    }

    #[test]
    fn an_edited_shared_install_is_refused_and_built_from_scratch() {
        let scratch = Scratch::new("edited");
        let (a, b) = (scratch.checkout("a"), scratch.checkout("b"));
        for paths in [&a, &b] {
            install(paths, &scratch.pin(), false, "build", fake_build).unwrap();
            oracle::write_install(paths, "build").unwrap();
        }
        fs::write(a.upstream.join("src/.DS_Store"), "x").unwrap();
        assert!(oracle::installed(&b).is_ok());

        fs::write(a.upstream.join("src/added.ts"), "x").unwrap();
        let error = oracle::installed(&b).err().unwrap();
        assert!(error.contains("was changed"), "{error}");
        install(&b, &scratch.pin(), false, "build", |shared| {
            assert!(!shared.upstream.join("src").exists());
            fake_build(shared)
        })
        .unwrap();
        assert!(oracle::installed(&a).is_ok());

        fs::write(a.upstream.join("bundles/hub.js"), "edited").unwrap();
        assert!(oracle::installed(&b).is_err());
    }

    #[test]
    fn a_link_to_an_install_that_moved_to_another_pin_is_refused() {
        let scratch = Scratch::new("moved");
        let (a, b) = (scratch.checkout("a"), scratch.checkout("b"));
        fake_build(&a).unwrap();
        link(&a.upstream, &b.upstream).unwrap();
        for paths in [&a, &b] {
            oracle::write_install(paths, "build").unwrap();
        }
        assert!(oracle::installed(&b).is_ok());
        let record = fs::read_to_string(&a.install).unwrap();
        fs::write(&a.install, record.replace(oracle::UPSTREAM_COMMIT, "0")).unwrap();
        assert!(oracle::installed(&b).is_err());
    }

    #[test]
    fn bundlers_get_the_upstream_path_without_the_link() {
        let scratch = Scratch::new("real");
        let paths = scratch.checkout("a");
        install(&paths, &scratch.pin(), false, "build", fake_build).unwrap();
        assert_eq!(
            paths.real_upstream(),
            fs::canonicalize(scratch.pin().join("upstream")).unwrap()
        );
    }

    #[test]
    fn a_refused_build_leaves_the_install_usable() {
        let scratch = Scratch::new("refused");
        let paths = scratch.checkout("a");
        install(&paths, &scratch.pin(), false, "build", fake_build).unwrap();
        oracle::write_install(&paths, "build").unwrap();
        let refused = install(&paths, &scratch.pin(), true, "build", |_| {
            Err("bad reference".to_owned())
        });
        assert!(refused.is_err());
        assert!(oracle::installed(&paths).is_ok());
    }

    #[test]
    fn setups_that_share_a_home_take_turns() {
        let scratch = Scratch::new("turns");
        let builds = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for name in ["a", "b", "c"] {
                let (scratch, builds) = (&scratch, &builds);
                scope.spawn(move || {
                    install(
                        &scratch.checkout(name),
                        &scratch.pin(),
                        false,
                        "build",
                        |shared| {
                            builds.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(100));
                            fake_build(shared)
                        },
                    )
                    .unwrap();
                });
            }
        });
        assert_eq!(builds.into_inner(), 1);
    }

    #[test]
    fn the_shared_install_is_named_by_the_home_or_by_an_earlier_link() {
        let scratch = Scratch::new("resolve");
        let home = scratch.0.join("home");
        let upstream = scratch.0.join("upstream");
        assert_eq!(resolve(None, &upstream, "new"), Ok(None));
        assert_eq!(
            resolve(Some(&home), &upstream, "new"),
            Ok(Some(home.join("new")))
        );
        assert!(resolve(Some(Path::new("home")), &upstream, "new").is_err());

        symlink(home.join("new/upstream"), &upstream).unwrap();
        assert_eq!(resolve(None, &upstream, "new"), Ok(Some(home.join("new"))));
    }

    #[test]
    fn a_link_to_another_pin_is_replaced_only_when_the_home_is_named() {
        let scratch = Scratch::new("repin");
        let home = scratch.0.join("home");
        let paths = scratch.checkout("a");
        fs::create_dir_all(home.join("old/upstream")).unwrap();
        link(&home.join("old/upstream"), &paths.upstream).unwrap();
        let error = resolve(None, &paths.upstream, &pin_name()).unwrap_err();
        assert!(error.contains(HOME_VARIABLE), "{error}");

        let dir = resolve(Some(&home), &paths.upstream, &pin_name())
            .unwrap()
            .unwrap();
        install(&paths, &dir, false, "build", fake_build).unwrap();
        assert_eq!(
            fs::read_link(&paths.upstream).unwrap(),
            dir.join("upstream")
        );
        assert!(home.join("old/upstream").is_dir());
    }

    #[test]
    fn a_checkouts_own_install_is_never_replaced() {
        let scratch = Scratch::new("own");
        let upstream = scratch.0.join("upstream");
        fs::create_dir_all(&upstream).unwrap();
        assert_eq!(resolve(None, &upstream, "new"), Ok(None));
        let error = resolve(Some(&scratch.0.join("home")), &upstream, "new").unwrap_err();
        assert!(error.contains("own install"), "{error}");
        assert!(upstream.is_dir());
    }
}
