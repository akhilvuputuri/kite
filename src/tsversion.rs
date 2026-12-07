//! Which TypeScript a project is built with, and what its unset options mean there.
//!
//! TypeScript 6 changed defaults that decide what tsc writes (`target`, `alwaysStrict`,
//! `rootDir`) and 7 removed `baseUrl` and `alwaysStrict: false`. kite build takes the
//! defaults of the TypeScript the project has installed. With none installed it builds
//! only what every supported version agrees on, and the caller refuses the rest.

use std::fs;
use std::path::Path;

use serde_json::Value;

/// A TypeScript whose defaults kite build knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeScript {
    V5,
    V6,
    /// 7.1 made ES2026 the default target and a known one.
    V7 {
        minor: u32,
    },
}

/// Every TypeScript kite build has been checked against: what a project without one
/// installed must agree with.
pub const ALL: [TypeScript; 4] = [
    TypeScript::V5,
    TypeScript::V6,
    TypeScript::V7 { minor: 0 },
    TypeScript::V7 { minor: 1 },
];

impl TypeScript {
    /// `target` when the config leaves it out.
    pub fn default_target(self) -> &'static str {
        match self {
            TypeScript::V5 => "es5",
            TypeScript::V6 | TypeScript::V7 { minor: 0 } => "es2025",
            TypeScript::V7 { .. } => "es2026",
        }
    }

    /// The targets this version knows at which tsc lowers none of the syntax kite build
    /// accepts. ES2025 and ES2026 add nothing to ES2022 that kite build compiles.
    pub fn plain_targets(self) -> &'static [&'static str] {
        match self {
            TypeScript::V5 => &["es2022", "es2023", "es2024", "esnext"],
            TypeScript::V6 | TypeScript::V7 { minor: 0 } => &["es2022", "es2023", "es2024", "es2025", "esnext"],
            TypeScript::V7 { .. } => &["es2022", "es2023", "es2024", "es2025", "es2026", "esnext"],
        }
    }

    /// Whether a file that is not a module gets `"use strict"`. 5: `alwaysStrict`, else
    /// `strict`, else no. 6: yes unless `alwaysStrict` is false. 7: always, since it
    /// removed `alwaysStrict: false` (an error it then ignores).
    pub fn always_strict(self, always_strict: Option<bool>, strict: Option<bool>) -> bool {
        match self {
            TypeScript::V5 => always_strict.or(strict).unwrap_or(false),
            TypeScript::V6 => always_strict.unwrap_or(true),
            TypeScript::V7 { .. } => true,
        }
    }

    /// Whether bare module names resolve through `baseUrl`; 7 removed it.
    pub fn follows_base_url(self) -> bool {
        !matches!(self, TypeScript::V7 { .. })
    }

    /// Whether outDir is laid out from the config's folder when `rootDir` is not set. 5 uses
    /// the folder the compiled sources share instead (the config's folder for `composite`).
    pub fn roots_at_config(self) -> bool {
        self != TypeScript::V5
    }
}

/// The TypeScript installed for the project: the nearest `node_modules/typescript` at or
/// above `dir`, where `npx tsc` finds it. A major kite build does not know is refused
/// rather than guessed at.
pub fn installed(dir: &Path) -> Result<Option<TypeScript>, String> {
    for folder in dir.ancestors() {
        let manifest = folder.join("node_modules/typescript/package.json");
        let Ok(text) = fs::read_to_string(&manifest) else {
            continue;
        };
        let shown = manifest.display();
        let version = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.get("version")?.as_str().map(str::to_string))
            .ok_or_else(|| format!("{shown}: no version"))?;
        let mut numbers = version.split(['.', '-']).map(|part| part.parse::<u32>().ok());
        let (major, minor) = (numbers.next().flatten(), numbers.next().flatten());
        return match (major, minor) {
            (Some(5), Some(_)) => Ok(Some(TypeScript::V5)),
            (Some(6), Some(_)) => Ok(Some(TypeScript::V6)),
            (Some(7), Some(minor)) => Ok(Some(TypeScript::V7 { minor })),
            _ => Err(format!(
                "{shown}: kite build knows the defaults of TypeScript 5, 6 and 7, not {version}; use tsc for this project"
            )),
        };
    }
    Ok(None)
}

/// The one value every version in `versions` gives, if they agree.
pub fn agreed<T: PartialEq>(versions: &[TypeScript], value: impl Fn(TypeScript) -> T) -> Option<T> {
    let mut values = versions.iter().map(|version| value(*version));
    let first = values.next()?;
    values.all(|other| other == first).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_version_is_the_nearest_one() {
        let dir = std::env::temp_dir().join(format!("kite-tsversion-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let write = |path: &str, version: &str| {
            let path = dir.join(path).join("node_modules/typescript");
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("package.json"), format!("{{ \"version\": \"{version}\" }}")).unwrap();
        };
        let deep = dir.join("app/packages/web");
        fs::create_dir_all(&deep).unwrap();
        write("", "5.9.3");
        assert_eq!(installed(&deep), Ok(Some(TypeScript::V5)));
        write("app", "7.1.1-rc");
        assert_eq!(installed(&deep), Ok(Some(TypeScript::V7 { minor: 1 })));
        write("app/packages/web", "6.0.3");
        assert_eq!(installed(&deep), Ok(Some(TypeScript::V6)));
        write("app/packages/web", "8.0.0");
        assert!(installed(&deep).unwrap_err().contains("not 8.0.0"));
        write("app/packages/web", "4.9.5");
        assert!(installed(&deep).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn defaults_follow_each_version() {
        assert_eq!(agreed(&ALL, TypeScript::default_target), None);
        assert_eq!(agreed(&ALL[1..3], TypeScript::default_target), Some("es2025"));
        // A script is strict in 6 and 7 unless 6 is told otherwise; 5 follows strict.
        assert_eq!(agreed(&ALL, |v| v.always_strict(Some(true), None)), Some(true));
        assert_eq!(agreed(&ALL, |v| v.always_strict(None, Some(true))), Some(true));
        assert_eq!(agreed(&ALL, |v| v.always_strict(None, None)), None);
        assert!(!TypeScript::V6.always_strict(Some(false), None));
        assert!(TypeScript::V7 { minor: 0 }.always_strict(Some(false), None));
        assert!(TypeScript::V5.follows_base_url() && !TypeScript::V7 { minor: 0 }.follows_base_url());
        assert!(!TypeScript::V5.roots_at_config() && TypeScript::V6.roots_at_config());
        assert!(!TypeScript::V7 { minor: 0 }.plain_targets().contains(&"es2026"));
        assert!(TypeScript::V7 { minor: 1 }.plain_targets().contains(&"es2026"));
    }
}
