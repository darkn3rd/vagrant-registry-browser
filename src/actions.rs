//! Pure helpers that build Vagrantfiles, commands and paths. No I/O here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One box to put in a Vagrantfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxSpec {
    pub tag: String,
    pub version: Option<String>,
    pub provider: Option<String>,
    pub arch: Option<String>,
}

impl BoxSpec {
    pub fn name(&self) -> &str {
        self.tag.rsplit('/').next().unwrap_or(&self.tag)
    }
}

fn machine_name(tag: &str) -> String {
    let n = tag.rsplit('/').next().unwrap_or(tag);
    let s: String = n
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() { "default".into() } else { s }
}

fn box_lines(spec: &BoxSpec, var: &str, indent: &str) -> String {
    let mut s = format!("{indent}{var}.vm.box = \"{}\"\n", spec.tag);
    if let Some(v) = &spec.version {
        s += &format!("{indent}{var}.vm.box_version = \"{v}\"\n");
    }
    if let Some(a) = spec.arch.as_deref().filter(|a| *a != "unknown") {
        s += &format!("{indent}{var}.vm.box_architecture = \"{a}\"\n");
    }
    if let Some(p) = &spec.provider {
        s += &format!(
            "{indent}{var}.vm.provider \"{p}\" do |p|\n{indent}  # p.memory = 2048\n{indent}  # p.cpus = 2\n{indent}end\n"
        );
    }
    s
}

/// Builds a Vagrantfile. One box gives a plain config, several give a multi-machine one.
pub fn vagrantfile(specs: &[BoxSpec]) -> String {
    let mut s = String::from(
        "# -*- mode: ruby -*-\n# vi: set ft=ruby :\n\nVagrant.configure(\"2\") do |config|\n",
    );
    match specs {
        [] => {}
        [one] => s += &box_lines(one, "config", "  "),
        many => {
            let mut used: BTreeMap<String, usize> = BTreeMap::new();
            for (i, spec) in many.iter().enumerate() {
                if i > 0 {
                    s.push('\n');
                }
                let base = machine_name(&spec.tag);
                let n = used.entry(base.clone()).or_insert(0);
                *n += 1;
                let name = if *n == 1 { base } else { format!("{base}_{n}") };
                s += &format!("  config.vm.define \"{name}\" do |m|\n");
                s += &box_lines(spec, "m", "    ");
                s += "  end\n";
            }
        }
    }
    s += "end\n";
    s
}

/// Filters for a `vagrant-registry-export registry export` run.
#[derive(Debug, Clone, Default)]
pub struct ExportSpec {
    pub registry: String,
    pub boxes: Vec<String>,
    pub version: Option<String>,
    pub provider: Option<String>,
    pub arch: Option<String>,
}

/// Arguments (without the program) for `vagrant-registry-export`.
pub fn export_args(spec: &ExportSpec, dest: &str) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "registry".into(),
        "export".into(),
        spec.registry.clone(),
        "--dest".into(),
        dest.into(),
    ];
    for b in &spec.boxes {
        a.push("--box".into());
        a.push(b.clone());
    }
    for (flag, val) in [
        ("--version", &spec.version),
        ("--provider", &spec.provider),
        ("--arch", &spec.arch),
    ] {
        if let Some(v) = val.as_deref().filter(|v| *v != "unknown") {
            a.push(flag.into());
            a.push(v.into());
        }
    }
    a
}

/// Groups `user/name` tags into one export per registry, keeping first-seen order.
pub fn group_exports(tags: &[String]) -> Vec<ExportSpec> {
    let mut out: Vec<ExportSpec> = Vec::new();
    for t in tags {
        let Some((user, name)) = t.split_once('/') else {
            continue;
        };
        match out.iter_mut().find(|e| e.registry == user) {
            Some(e) => e.boxes.push(name.to_string()),
            None => out.push(ExportSpec {
                registry: user.into(),
                boxes: vec![name.into()],
                ..Default::default()
            }),
        }
    }
    out
}

/// Arguments for `vagrant box add` for a single provider/arch of a version.
pub fn box_add_args(tag: &str, version: &str, provider: &str, arch: &str) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "box".into(),
        "add".into(),
        tag.into(),
        "--box-version".into(),
        version.into(),
        "--provider".into(),
        provider.into(),
    ];
    if arch != "unknown" {
        a.push("--architecture".into());
        a.push(arch.into());
    }
    a
}

/// Quotes an argument for display as a shell command line.
pub fn shell_join(program: &str, args: &[String]) -> String {
    let mut s = program.to_string();
    for a in args {
        s.push(' ');
        if a.is_empty()
            || a.chars()
                .any(|c| c.is_whitespace() || "\"'$`&|;<>()".contains(c))
        {
            s += &format!("\"{}\"", a.replace('"', "\\\""));
        } else {
            s += a;
        }
    }
    s
}

/// Default path for a downloaded box file.
pub fn download_path(root: &Path, tag: &str, version: &str, provider: &str, arch: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in tag.split('/') {
        p.push(part);
    }
    p.push(version);
    p.push(format!("{provider}-{arch}.box"));
    p
}

/// Looks for an executable on PATH (adds `.exe` on Windows).
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    for dir in std::env::split_paths(&path) {
        for ext in exts {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `2025-10-26T23:10:15Z` -> `2025-10-26`.
pub fn short_date(s: Option<&str>) -> String {
    match s {
        Some(s) if s.len() >= 10 => s[..10].to_string(),
        Some(s) => s.to_string(),
        None => "-".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(tag: &str) -> BoxSpec {
        BoxSpec {
            tag: tag.into(),
            version: Some("1.0".into()),
            provider: Some("virtualbox".into()),
            arch: Some("amd64".into()),
        }
    }

    #[test]
    fn single_vagrantfile() {
        let v = vagrantfile(&[spec("bento/ubuntu-26.04")]);
        assert!(v.contains("  config.vm.box = \"bento/ubuntu-26.04\"\n"));
        assert!(v.contains("config.vm.box_version = \"1.0\""));
        assert!(v.contains("config.vm.box_architecture = \"amd64\""));
        assert!(v.contains("config.vm.provider \"virtualbox\" do |p|"));
        assert!(!v.contains("define"));
        assert!(v.ends_with("end\n"));
    }

    #[test]
    fn multi_vagrantfile_unique_names() {
        let v = vagrantfile(&[
            spec("bento/ubuntu-26.04"),
            spec("other/ubuntu-26.04"),
            spec("x/Debian 12"),
        ]);
        assert!(v.contains("config.vm.define \"ubuntu_26_04\" do |m|"));
        assert!(v.contains("config.vm.define \"ubuntu_26_04_2\" do |m|"));
        assert!(v.contains("config.vm.define \"debian_12\" do |m|"));
        assert!(v.contains("    m.vm.box = \"other/ubuntu-26.04\""));
    }

    #[test]
    fn unknown_arch_omitted() {
        let mut s = spec("a/b");
        s.arch = Some("unknown".into());
        assert!(!vagrantfile(&[s]).contains("box_architecture"));
    }

    #[test]
    fn export_command() {
        let e = ExportSpec {
            registry: "bento".into(),
            boxes: vec!["ubuntu-26.04".into()],
            version: Some("202606.01.0".into()),
            provider: Some("virtualbox".into()),
            arch: Some("amd64".into()),
        };
        assert_eq!(
            shell_join("vagrant-registry-export", &export_args(&e, "./my export")),
            "vagrant-registry-export registry export bento --dest \"./my export\" --box ubuntu-26.04 --version 202606.01.0 --provider virtualbox --arch amd64"
        );
    }

    #[test]
    fn groups_by_registry() {
        let g = group_exports(&[
            "bento/a".into(),
            "gen/b".into(),
            "bento/c".into(),
            "bad".into(),
        ]);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].registry, "bento");
        assert_eq!(g[0].boxes, vec!["a", "c"]);
        assert_eq!(g[1].boxes, vec!["b"]);
    }

    #[test]
    fn box_add() {
        assert_eq!(
            box_add_args("bento/x", "1", "libvirt", "unknown").join(" "),
            "box add bento/x --box-version 1 --provider libvirt"
        );
    }

    #[test]
    fn formatting() {
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(short_date(Some("2025-10-26T23:10:15Z")), "2025-10-26");
        let p = download_path(Path::new("dl"), "bento/u", "1", "vb", "amd64");
        assert!(p.ends_with(Path::new("bento").join("u").join("1").join("vb-amd64.box")));
    }
}
