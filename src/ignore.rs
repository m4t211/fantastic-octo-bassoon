//! Reglas de exclusión simples, leídas de `.selloignore`.
//!
//! Soporta:
//! - una regla por línea, `#` para comentarios
//! - `*` (cualquier cosa salvo `/`), `**` (cualquier cosa), `?` (un carácter)
//! - patrones con `/` se aplican a la ruta relativa; sin `/`, al nombre base
//! - `/algo` ancla el patrón a la raíz del repositorio
//! - `carpeta/` solo excluye directorios
//!
//! No soporta negaciones (`!patrón`); se mantiene deliberadamente simple.

use std::fs;
use std::io;
use std::path::Path;

const DEFAULT_RULES: &str = ".sello\n.git\n";

#[derive(Debug, Clone)]
struct Pattern {
    glob: String,
    dir_only: bool,
    anchored: bool,
}

#[derive(Debug, Default)]
pub struct Ignore {
    patterns: Vec<Pattern>,
}

impl Ignore {
    pub fn load(root: &Path) -> io::Result<Self> {
        let mut ignore = Ignore::default();
        ignore.add_rules(DEFAULT_RULES);

        match fs::read_to_string(root.join(".selloignore")) {
            Ok(text) => ignore.add_rules(&text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        Ok(ignore)
    }

    fn add_rules(&mut self, text: &str) {
        for line in text.lines() {
            if let Some(pattern) = parse_pattern(line) {
                self.patterns.push(pattern);
            }
        }
    }

    /// ¿La ruta relativa `rel` (con `/` como separador) está excluida?
    pub fn matched(&self, rel: &str, is_dir: bool) -> bool {
        let rel = rel.trim_matches('/');
        if rel.is_empty() {
            return false;
        }
        let base = rel.rsplit('/').next().unwrap_or(rel);

        self.patterns.iter().any(|pattern| {
            if pattern.dir_only && !is_dir {
                return false;
            }
            let target = if pattern.anchored || pattern.glob.contains('/') {
                rel
            } else {
                base
            };
            glob_match(&pattern.glob, target)
        })
    }
}

fn parse_pattern(line: &str) -> Option<Pattern> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let mut glob = line.to_string();
    let dir_only = glob.ends_with('/');
    if dir_only {
        glob.pop();
    }
    let anchored = glob.starts_with('/');
    if anchored {
        glob.remove(0);
    }
    if glob.is_empty() {
        return None;
    }

    Some(Pattern {
        glob,
        dir_only,
        anchored,
    })
}

/// Compara un patrón glob con un texto.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    glob_from(&pattern, &text)
}

fn glob_from(pattern: &[char], text: &[char]) -> bool {
    let Some(&first) = pattern.first() else {
        return text.is_empty();
    };

    match first {
        '*' => {
            if pattern.get(1) == Some(&'*') {
                let rest = &pattern[2..];
                // `**/` también puede no consumir ningún directorio.
                if rest.first() == Some(&'/') && glob_from(&rest[1..], text) {
                    return true;
                }
                (0..=text.len()).any(|i| glob_from(rest, &text[i..]))
            } else {
                let mut i = 0;
                loop {
                    if glob_from(&pattern[1..], &text[i..]) {
                        return true;
                    }
                    if i == text.len() || text[i] == '/' {
                        return false;
                    }
                    i += 1;
                }
            }
        }
        '?' => !text.is_empty() && text[0] != '/' && glob_from(&pattern[1..], &text[1..]),
        literal => !text.is_empty() && text[0] == literal && glob_from(&pattern[1..], &text[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ignore(rules: &str) -> Ignore {
        let mut ig = Ignore::default();
        ig.add_rules(rules);
        ig
    }

    #[test]
    fn glob_basico() {
        assert!(glob_match("*.txt", "nota.txt"));
        assert!(!glob_match("*.txt", "carpeta/nota.txt")); // `*` no cruza `/`
        assert!(!glob_match("*.txt", "nota.md"));
        assert!(glob_match("nota?.txt", "nota1.txt"));
        assert!(!glob_match("nota?.txt", "nota10.txt"));
        assert!(glob_match("a/**/z", "a/b/c/z"));
        assert!(glob_match("a/**/z", "a/z"));
        assert!(glob_match("**/*.log", "x/y/z.log"));
        assert!(glob_match("*", "cualquier-cosa"));
        assert!(!glob_match("*", "con/barras"));
    }

    #[test]
    fn reglas_de_archivo() {
        let ig = ignore("*.log\ncarpeta/\n/temporal\n");
        assert!(ig.matched("app.log", false));
        assert!(ig.matched("sub/app.log", false));
        assert!(ig.matched("app.log", true)); // también excluye un directorio con ese nombre
        assert!(ig.matched("carpeta", true));
        assert!(ig.matched("x/carpeta", true));
        assert!(!ig.matched("carpeta", false));
        assert!(ig.matched("temporal", false));
        assert!(!ig.matched("sub/temporal", false)); // anclado a la raíz
        assert!(!ig.matched("normal.txt", false));
    }

    #[test]
    fn ignorados_por_defecto() {
        let ig = ignore(DEFAULT_RULES);
        assert!(ig.matched(".sello", true));
        assert!(ig.matched(".git", true));
        assert!(ig.matched("sub/.git", true));
        assert!(!ig.matched("src/main.rs", false));
    }
}
