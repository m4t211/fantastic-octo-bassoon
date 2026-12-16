use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_sello")
}

struct TempRepo {
    dir: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let unique = format!(
            "sello-test-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        TempRepo { dir }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(bin())
            .args(args)
            .current_dir(&self.dir)
            .output()
            .expect("no se pudo ejecutar sello")
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "sello {:?} falló:\nstdout: {}\nstderr: {}",
            args,
            stdout(&output),
            stderr(&output)
        );
        stdout(&output)
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.join(path)).unwrap()
    }

    fn first_commit_id(&self) -> String {
        let log = self.ok(&["log"]);
        log.lines()
            .rfind(|line| line.starts_with("commit "))
            .expect("el log no tiene commits")
            .trim_start_matches("commit ")
            .to_string()
    }

    fn last_commit_id(&self) -> String {
        let log = self.ok(&["log"]);
        log.lines()
            .find(|line| line.starts_with("commit "))
            .expect("el log no tiene commits")
            .trim_start_matches("commit ")
            .to_string()
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn flujo_completo_commit_log_y_restore_parcial() {
    let repo = TempRepo::new("flujo");
    repo.write("nota.txt", "hola\n");
    repo.write("otra.txt", "mundo\n");

    repo.ok(&["init"]);

    let status = repo.ok(&["status"]);
    assert!(status.contains("nuevos (2)"), "status: {}", status);

    let commit = repo.ok(&["commit", "-m", "primera"]);
    assert!(
        commit.contains("2 archivos guardados"),
        "commit: {}",
        commit
    );

    let log = repo.ok(&["log"]);
    assert!(log.contains("primera"), "log: {}", log);

    let status = repo.ok(&["status"]);
    assert!(status.contains("Sin cambios"), "status: {}", status);

    repo.write("nota.txt", "hola v2\n");
    let commit = repo.ok(&["commit", "-m", "segunda"]);
    assert!(commit.contains("1 modificados"), "commit: {}", commit);

    let first = repo.first_commit_id();
    repo.ok(&["restore", &first, "nota.txt"]);
    assert_eq!(repo.read("nota.txt"), "hola\n");
    assert_eq!(repo.read("otra.txt"), "mundo\n");
}

#[test]
fn restore_total_revive_borrados_y_mueve_head() {
    let repo = TempRepo::new("total");
    repo.write("a.txt", "aaa\n");
    repo.write("b.txt", "bbb\n");
    repo.ok(&["init"]);
    repo.ok(&["commit", "-m", "base"]);
    let base = repo.last_commit_id();

    fs::remove_file(repo.dir.join("b.txt")).unwrap();
    repo.ok(&["commit", "-m", "sin b"]);
    assert!(!repo.dir.join("b.txt").exists());

    repo.ok(&["restore", &base]);
    assert_eq!(repo.read("b.txt"), "bbb\n");
    assert_eq!(repo.read("a.txt"), "aaa\n");

    // HEAD volvió al commit base: el historial termina en "base".
    let log = repo.ok(&["log"]);
    assert!(log.lines().next().unwrap().contains(&base), "log: {}", log);
}

#[test]
fn selloignore_y_check() {
    let repo = TempRepo::new("ignore");
    repo.write(".selloignore", "*.log\n");
    repo.write("importante.txt", "sí\n");
    repo.write("depuracion.log", "no\n");
    repo.ok(&["init"]);

    let commit = repo.ok(&["commit", "-m", "con ignore"]);
    assert!(
        commit.contains("2 archivos guardados"),
        "commit: {}",
        commit
    );

    let show = repo.ok(&["show", &repo.last_commit_id()]);
    assert!(show.contains("importante.txt"), "show: {}", show);
    assert!(show.contains(".selloignore"), "show: {}", show);
    assert!(!show.contains("depuracion.log"), "show: {}", show);

    let check = repo.ok(&["check"]);
    assert!(check.contains("OK:"), "check: {}", check);

    let status = repo.ok(&["status"]);
    assert!(status.contains("Sin cambios"), "status: {}", status);
}

#[test]
fn cat_devuelve_contenido_antiguo() {
    let repo = TempRepo::new("cat");
    repo.write("nota.txt", "versión 1\n");
    repo.ok(&["init"]);
    repo.ok(&["commit", "-m", "v1"]);
    let first = repo.last_commit_id();

    repo.write("nota.txt", "versión 2\n");
    let content = repo.ok(&["cat", &first, "nota.txt"]);
    assert_eq!(content, "versión 1\n");
}

#[test]
fn commit_sin_cambios_falla() {
    let repo = TempRepo::new("sin-cambios");
    repo.write("a.txt", "a\n");
    repo.ok(&["init"]);
    repo.ok(&["commit", "-m", "uno"]);

    let output = repo.run(&["commit", "-m", "dos"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no hay cambios"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn init_dos_veces_falla() {
    let repo = TempRepo::new("doble-init");
    let _ = repo.ok(&["init"]);
    let output = repo.run(&["init"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("ya tiene un repositorio"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn sin_argumentos_fuera_de_una_terminal_muestra_ayuda() {
    let repo = TempRepo::new("ayuda");
    let output = repo.run(&[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("interfaz interactiva"),
        "{}",
        stdout(&output)
    );
}
