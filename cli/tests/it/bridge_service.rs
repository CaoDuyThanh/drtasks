//! `scripts/bridge-service.sh install` (T-98): the unit is verified under a temporary name that ends in
//! `.service` (systemd 245 refuses any other name), and an invalid unit is refused and nothing is
//! installed. The real systemd is never touched: `systemctl` and `systemd-analyze` are fakes on the PATH,
//! and the unit folder is a temporary one.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::CommandWithin;

/// The fakes: `systemctl` succeeds and logs its arguments; `systemd-analyze` logs the file name it was
/// given and refuses it with systemd 245's message when the name does not end in `.service`, and refuses
/// any unit whose text contains `BROKEN_UNIT`.
fn fake_bin(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("calls.log");
    write_exec(
        &bin.join("systemctl"),
        &format!("#!/bin/sh\necho \"systemctl $*\" >> '{}'\nexit 0\n", log.display()),
    );
    write_exec(
        &bin.join("systemd-analyze"),
        &format!(
            "#!/bin/sh\n\
             f=\"$3\"\n\
             echo \"verify $f\" >> '{log}'\n\
             case \"$f\" in\n\
               *.service) ;;\n\
               *) echo \"Failed to prepare filename $f: Invalid argument\" >&2; exit 1 ;;\n\
             esac\n\
             if grep -q BROKEN_UNIT \"$f\"; then echo \"$f: unit is invalid\" >&2; exit 1; fi\n\
             exit 0\n",
            log = log.display()
        ),
    );
    bin
}

fn write_exec(path: &Path, text: &str) {
    crate::common::launch::write_script(path, text).unwrap();
}

/// A scratch folder with a fake drtasks command whose path is `drtasks_name` (the path goes into the unit).
fn scratch(tag: &str, drtasks_name: &str) -> (PathBuf, PathBuf) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("drtasks-bridge-service-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let drtasks = dir.join(drtasks_name);
    write_exec(&drtasks, "#!/bin/sh\nexit 0\n");
    (dir, drtasks)
}

/// Runs `scripts/bridge-service.sh <arg>` with the fakes first on the PATH (unless `path` is given), the
/// codex command as `DRTASKS_CODEX_BIN` when one is given, and nothing else from the environment.
fn run_script(dir: &Path, drtasks: &Path, arg: &str, codex: Option<&Path>, path: Option<String>) -> std::process::Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/bridge-service.sh");
    let path = path.unwrap_or_else(|| format!("{}:{}", fake_bin(dir).display(), std::env::var("PATH").unwrap_or_default()));
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .arg(arg)
        .env_clear()
        .env("PATH", path)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("DRTASKS_BIN", drtasks);
    if let Some(codex) = codex {
        cmd.env("DRTASKS_CODEX_BIN", codex);
    }
    cmd.output_within()
}

fn install(dir: &Path, drtasks: &Path) -> std::process::Output {
    run_script(dir, drtasks, "install", None, None)
}

/// A fake codex: an executable named `codex` in a folder of its own (the folder is what nvm gives it).
fn fake_codex(dir: &Path, folder: &str) -> PathBuf {
    let bin = dir.join(folder);
    std::fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    write_exec(&codex, "#!/bin/sh\nexit 0\n");
    codex
}

#[test]
fn install_verifies_a_temporary_unit_whose_name_ends_in_service_then_writes_and_enables_it() {
    let (dir, drtasks) = scratch("good", "drtasks");
    let o = install(&dir, &drtasks);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let verified = calls.lines().find(|l| l.starts_with("verify ")).expect("the unit was verified");
    assert!(verified.ends_with(".service"), "the verify step names a .service file: {verified}");
    let unit = dir.join("config/systemd/user/drtasks-bridge.service");
    assert!(unit.is_file(), "the unit is written under its real name");
    assert!(calls.contains("systemctl --user enable drtasks-bridge.service"), "{calls}");
    // the fake reports the unit active, so the install restarts it; the stopped branch (start) is in scripts/install-test.sh
    assert!(calls.contains("systemctl --user restart drtasks-bridge.service"), "a running unit is restarted: {calls}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_invalid_unit_is_refused_and_nothing_is_installed() {
    // the path of the command goes into the unit, so a path with the marker makes the unit invalid
    let (dir, drtasks) = scratch("bad", "drtasks-BROKEN_UNIT");
    let o = install(&dir, &drtasks);
    assert!(!o.status.success(), "an invalid unit is refused");
    assert!(String::from_utf8_lossy(&o.stderr).contains("does not verify"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!dir.join("config/systemd/user/drtasks-bridge.service").exists(), "nothing was installed");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
    assert!(!calls.contains("enable"), "the unit is not enabled: {calls}");
    let _ = std::fs::remove_dir_all(&dir);
}

// T-100: codex is not on the PATH of a systemd user service, so the unit names it and the folder it lives in.

#[test]
fn render_writes_the_codex_path_and_its_folder_into_the_unit_without_systemd() {
    let (dir, drtasks) = scratch("render-codex", "drtasks");
    let codex = fake_codex(&dir, "nvm/bin");
    let o = run_script(&dir, &drtasks, "render", Some(&codex), None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let unit = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(unit.lines().any(|l| l == format!("ExecStart={} bridge", drtasks.display())), "{unit}");
    assert!(unit.lines().any(|l| l == format!("Environment=DRTASKS_CODEX_BIN={}", codex.display())), "{unit}");
    let folder = codex.parent().unwrap().display();
    assert!(unit.lines().any(|l| l.starts_with(&format!("Environment=PATH={folder}:"))), "codex's folder comes first on PATH: {unit}");
    assert!(!unit.contains("@DRTASKS_BIN@") && !unit.contains("@CODEX_ENV@"), "every placeholder is replaced: {unit}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_without_a_codex_warns_and_still_installs_the_unit_with_no_codex_line() {
    let (dir, drtasks) = scratch("no-codex", "drtasks");
    // a PATH with the fakes and the system folders only: no codex on it
    let path = format!("{}:/usr/bin:/bin", fake_bin(&dir).display());
    let o = run_script(&dir, &drtasks, "install", None, Some(path));
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{stderr}");
    assert!(stderr.contains("codex was not found"), "the install says codex is missing: {stderr}");
    let unit = std::fs::read_to_string(dir.join("config/systemd/user/drtasks-bridge.service")).unwrap();
    assert!(!unit.contains("Environment="), "no codex line without a codex: {unit}");
    assert!(unit.contains("ExecStart="), "the unit is still written: {unit}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_codex_path_that_systemd_could_misread_is_warned_about_and_left_out_of_the_unit() {
    let (dir, drtasks) = scratch("odd-codex", "drtasks");
    let codex = fake_codex(&dir, "nvm with space/bin");
    let o = run_script(&dir, &drtasks, "render", Some(&codex), None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let unit = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(!unit.contains("Environment="), "the path with a space is not written: {unit}");
    assert!(String::from_utf8_lossy(&o.stderr).contains("could misread"), "{}", String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_with_a_codex_writes_its_path_and_folder_into_the_verified_unit() {
    let (dir, drtasks) = scratch("install-codex", "drtasks");
    let codex = fake_codex(&dir, "nvm/bin");
    let o = run_script(&dir, &drtasks, "install", Some(&codex), None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    assert!(calls.lines().any(|l| l.starts_with("verify ") && l.ends_with(".service")), "the unit is verified: {calls}");
    let unit = std::fs::read_to_string(dir.join("config/systemd/user/drtasks-bridge.service")).unwrap();
    assert!(unit.contains(&format!("Environment=DRTASKS_CODEX_BIN={}\n", codex.display())), "{unit}");
    assert!(unit.contains(&format!("Environment=PATH={}:", codex.parent().unwrap().display())), "{unit}");
    let _ = std::fs::remove_dir_all(&dir);
}
