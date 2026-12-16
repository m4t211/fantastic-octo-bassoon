//! sello — control de versiones minimalista para archivos normales.
//!
//! Uso rápido:
//!   sello init
//!   sello status
//!   sello commit -m "primera instantánea"
//!   sello log
//!   sello restore <id>

mod ignore;
mod repo;
mod sha256;
mod tui;

use std::io::IsTerminal;
use std::path::Path;
use std::process;

use repo::{short, Repo};

type CliResult = Result<(), String>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("sello: {}", err);
        process::exit(1);
    }
}

fn run(args: &[String]) -> CliResult {
    let Some(command) = args.first().map(|arg| arg.as_str()) else {
        if std::io::stdout().is_terminal() && std::io::stdin().is_terminal() {
            return tui::run();
        }
        print_help();
        return Ok(());
    };
    let rest = &args[1..];

    match command {
        "-h" | "--help" | "help" | "ayuda" => {
            print_help();
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!("sello {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "init" | "iniciar" => cmd_init(rest),
        "status" | "estado" => with_repo(cmd_status),
        "commit" | "guardar" => with_repo(|repo| cmd_commit(rest, repo)),
        "log" | "historial" => with_repo(|repo| cmd_log(rest, repo)),
        "show" | "mostrar" => with_repo(|repo| cmd_show(rest, repo)),
        "cat" => with_repo(|repo| cmd_cat(rest, repo)),
        "restore" | "restaurar" => with_repo(|repo| cmd_restore(rest, repo)),
        "check" | "verificar" => with_repo(cmd_check),
        other => Err(format!(
            "comando desconocido: `{}`\nPrueba `sello help`",
            other
        )),
    }
}

fn with_repo<F>(action: F) -> CliResult
where
    F: FnOnce(&Repo) -> CliResult,
{
    let cwd = std::env::current_dir()
        .map_err(|err| format!("no se pudo obtener el directorio actual: {}", err))?;
    let repo = Repo::open(&cwd)?;
    action(&repo)
}

fn cmd_init(args: &[String]) -> CliResult {
    if args.len() > 1 {
        return Err("uso: sello init [directorio]".to_string());
    }
    let dir = args.first().map(|arg| arg.as_str()).unwrap_or(".");
    let repo = Repo::init(Path::new(dir))?;
    println!("Repositorio sello creado en {}", repo.root.display());
    println!("Guarda tu primera instantánea con: sello commit -m \"primer commit\"");
    Ok(())
}

fn cmd_status(repo: &Repo) -> CliResult {
    let status = repo.status()?;
    println!("Repositorio: {}", repo.root.display());

    match repo.head()? {
        Some(id) => {
            let commit = repo.read_commit(&id)?;
            println!(
                "Último commit: {} {}",
                short(&commit.id),
                first_line(&commit.message)
            );
        }
        None => println!("Todavía no hay commits."),
    }

    let changed =
        !status.added.is_empty() || !status.modified.is_empty() || !status.deleted.is_empty();
    if !changed {
        println!(
            "\nSin cambios: {} archivos coinciden con el último commit.",
            status.unchanged
        );
        return Ok(());
    }

    println!("\nCambios pendientes:");
    print_group("nuevos", &status.added);
    print_group("modificados", &status.modified);
    print_group("borrados", &status.deleted);
    println!("\nGuarda los cambios con: sello commit -m \"mensaje\"");
    Ok(())
}

fn key_values(args: &[String], allowed: &[&str]) -> Result<Vec<(String, String)>, String> {
    let mut values = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        let (key, value) = match arg.split_once('=') {
            Some((key, value)) => (key.to_string(), Some(value.to_string())),
            None => (arg.clone(), None),
        };
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "opción desconocida: `{}`\nPrueba `sello help`",
                arg
            ));
        }
        let value = match value {
            Some(value) => value,
            None => {
                index += 1;
                args.get(index)
                    .cloned()
                    .ok_or_else(|| format!("falta el valor después de `{}`", key))?
            }
        };
        values.push((key, value));
        index += 1;
    }
    Ok(values)
}

fn cmd_commit(args: &[String], repo: &Repo) -> CliResult {
    let mut message: Option<String> = None;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-m" || arg == "--message" || arg == "--mensaje" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "falta el mensaje después de -m".to_string())?;
            message = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--message=") {
            message = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("-m=") {
            message = Some(value.to_string());
        } else if arg.starts_with("-m") && arg.len() > 2 {
            message = Some(arg[2..].to_string());
        } else {
            return Err(format!(
                "opción desconocida para commit: `{}`\nUso: sello commit -m \"mensaje\"",
                arg
            ));
        }
        index += 1;
    }

    let message =
        message.ok_or_else(|| "falta el mensaje: usa `sello commit -m \"mensaje\"`".to_string())?;
    let summary = repo.commit(&message)?;

    println!("[{}] {}", short(&summary.id), first_line(&message));
    println!(
        "{} archivos guardados ({} nuevos, {} modificados, {} borrados)",
        summary.total, summary.added, summary.modified, summary.deleted
    );
    Ok(())
}

fn cmd_log(args: &[String], repo: &Repo) -> CliResult {
    let mut max = usize::MAX;
    for (key, value) in key_values(args, &["-n", "--max"])? {
        let _ = key;
        max = value
            .parse()
            .map_err(|_| format!("número inválido: {}", value))?;
    }

    let commits = repo.history(max)?;
    if commits.is_empty() {
        println!("Todavía no hay commits.");
        return Ok(());
    }

    for (position, commit) in commits.iter().enumerate() {
        if position > 0 {
            println!();
        }
        println!("commit {}", commit.id);
        if let Some(parent) = &commit.parent {
            println!("padre: {}", short(parent));
        }
        println!("fecha: {}", repo::format_time(commit.date));
        println!("autor: {}", commit.author);
        println!("archivos: {}", commit.entries.len());
        for line in commit.message.lines() {
            println!();
            println!("    {}", line);
        }
    }
    Ok(())
}

fn cmd_show(args: &[String], repo: &Repo) -> CliResult {
    if args.len() != 1 {
        return Err("uso: sello show <id>".to_string());
    }
    let commit = repo.read_commit(&args[0])?;

    println!("commit {}", commit.id);
    if let Some(parent) = &commit.parent {
        println!("padre: {}", short(parent));
    }
    println!("fecha: {}", repo::format_time(commit.date));
    println!("autor: {}", commit.author);
    for line in commit.message.lines() {
        println!();
        println!("    {}", line);
    }
    println!();
    println!("archivos ({}):", commit.entries.len());
    for entry in &commit.entries {
        println!(
            "  {:>10}  {}  {}",
            human_size(entry.size),
            short(&entry.blob),
            entry.path
        );
    }
    Ok(())
}

fn cmd_cat(args: &[String], repo: &Repo) -> CliResult {
    if args.len() != 2 {
        return Err("uso: sello cat <id> <archivo>".to_string());
    }
    let commit = repo.read_commit(&args[0])?;
    let wanted = repo::normalize_rel(&args[1])?;
    let entry = commit
        .entries
        .iter()
        .find(|entry| entry.path == wanted)
        .ok_or_else(|| format!("`{}` no existe en el commit {}", args[1], short(&commit.id)))?;
    let data = repo.read_object(&entry.blob)?;

    use std::io::Write;
    std::io::stdout()
        .write_all(&data)
        .map_err(|err| format!("no se pudo escribir en la salida: {}", err))?;
    Ok(())
}

fn cmd_restore(args: &[String], repo: &Repo) -> CliResult {
    let id = args
        .first()
        .ok_or_else(|| "uso: sello restore <id> [archivo...]".to_string())?;
    if id.starts_with('-') {
        return Err(format!(
            "opción desconocida: `{}`\nUso: sello restore <id> [archivo...]",
            id
        ));
    }
    let paths: Vec<String> = args[1..].to_vec();
    let restored = repo.restore(id, &paths)?;

    if paths.is_empty() {
        println!(
            "Restaurados {} archivos del commit {}.",
            restored.written.len(),
            short(repo.head()?.as_deref().unwrap_or(id))
        );
    } else {
        println!(
            "Restaurados {} archivos del commit {}.",
            restored.written.len(),
            short(repo.resolve(id)?.as_str())
        );
    }
    if !restored.removed.is_empty() {
        println!(
            "Eliminados {} archivos que no estaban en ese commit:",
            restored.removed.len()
        );
        for path in &restored.removed {
            println!("  {}", path);
        }
    }
    Ok(())
}

fn cmd_check(repo: &Repo) -> CliResult {
    let report = repo.check()?;
    if report.bad.is_empty() {
        println!("OK: {} objetos verificados.", report.ok);
        if let Some(id) = repo.head()? {
            let commit = repo.read_commit(&id)?;
            println!(
                "HEAD: {} {}",
                short(&commit.id),
                first_line(&commit.message)
            );
        }
        Ok(())
    } else {
        for bad in &report.bad {
            eprintln!("  dañado: {}", bad);
        }
        Err(format!("{} objetos con problemas", report.bad.len()))
    }
}

fn print_group(label: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    println!("  {} ({}):", label, paths.len());
    for path in paths {
        println!("    {}", path);
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", size, UNITS[unit])
    }
}

fn print_help() {
    println!(
        "sello {} — control de versiones minimalista para archivos normales

USO:
  sello                    Abre la interfaz interactiva (dentro de un repositorio)
  sello <comando> [opciones]

COMANDOS:
  init [dir]              Crea un repositorio (.sello/) en el directorio
  status                  Muestra archivos nuevos, modificados y borrados
  commit -m \"mensaje\"      Guarda una instantánea de los archivos
  log [-n N]              Muestra el historial de instantáneas
  show <id>               Detalle de una instantánea y sus archivos
  cat <id> <archivo>      Imprime un archivo tal como estaba en una instantánea
  restore <id> [archivo…] Restaura todo (o archivos concretos) desde una instantánea
  check                   Verifica la integridad de los objetos guardados
  version                 Muestra la versión
  help                    Muestra esta ayuda

INTERFAZ (sin argumentos):
  ↑/↓ · j/k   mover      tab  cambiar panel     enter  abrir / vista previa
  r  restaurar commit o archivo                  c  crear commit
  R  recargar            ?  ayuda               q  salir

Los ids son hashes SHA-256; basta con un prefijo de 4 o más caracteres.
También se aceptan alias: iniciar, estado, guardar, historial, mostrar, restaurar, verificar.

EJEMPLO:
  mkdir notas && cd notas
  sello init
  echo \"hola\" > nota.txt
  sello commit -m \"primera nota\"
  sello log
  sello restore <id> nota.txt

CONFIGURACIÓN:
  .selloignore             Patrones para excluir archivos y carpetas
  SELLO_AUTHOR             Autor que se guarda en cada commit",
        env!("CARGO_PKG_VERSION")
    );
}
