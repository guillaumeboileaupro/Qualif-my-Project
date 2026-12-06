//! Construction de l'argv `docker run` : fonction pure, testée sans Docker.
//!
//! Le durcissement est fixe (SECURITY.md, T01 §2) ; seuls le nom, l'image, les limites, la source
//! et la commande de l'étape (issue du registre figé) varient.

use std::{ffi::OsString, path::Path};

use qmp_contracts::{api::CampaignId, gateway::ResourceLimits};
use qmp_domain::ImageDigest;

/// Utilisateur non privilégié des conteneurs (`nobody`).
pub const CONTAINER_USER: &str = "65534:65534";
/// Étiquette posée sur tout conteneur créé par le runner.
pub const MANAGED_LABEL: &str = "qmp.managed";
/// Étiquette portant l'identifiant de campagne.
pub const CAMPAIGN_LABEL: &str = "qmp.campaign";
/// Point de montage de la source, en lecture seule.
pub const SOURCE_MOUNT: &str = "/src";
/// Espace de travail jetable (tmpfs borné).
pub const WORKDIR: &str = "/work";
/// Taille du tmpfs `/tmp` (Mio).
pub const TMP_MIB: u32 = 64;

/// Copie de travail de la source, créée par l'utilisateur du conteneur dans le tmpfs.
pub const REPO_DIR: &str = "/work/repo";

/// Script d'amorce, constant : copie la source dans l'espace jetable puis exécute l'étape.
/// La commande de l'étape est passée en paramètres positionnels (`"$@"`), jamais interpolée.
pub const BOOTSTRAP: &str = "mkdir /work/repo && cp -R /src/. /work/repo/ && chmod -R u+w /work/repo && cd /work/repo && exec \"$@\"";

/// Conteneur à lancer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSpec<'a> {
    pub name: &'a str,
    pub campaign: CampaignId,
    pub image: &'a ImageDigest,
    /// Arbre de l'instantané sur l'hôte, monté en lecture seule.
    pub source: &'a Path,
    /// Commande de l'étape (registre figé).
    pub argv: &'a [String],
    /// Réseau ouvert : étape de préparation uniquement.
    pub network: bool,
    pub limits: ResourceLimits,
}

/// Un chemin hôte monté par `--mount` ne doit contenir ni virgule ni `=` (séparateurs de
/// l'option), ni caractère de contrôle.
#[must_use]
pub fn mountable(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|p| !p.chars().any(|c| c == ',' || c == '=' || c.is_control()))
}

fn push(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

fn cpus(millis: u32) -> String {
    format!("{}.{:03}", millis / 1000, millis % 1000)
}

/// Argv complet de `docker run` (sans le binaire).
#[must_use]
pub fn run_args(spec: &ContainerSpec<'_>) -> Vec<OsString> {
    let l = spec.limits;
    let mut args: Vec<OsString> = Vec::new();
    push(&mut args, &["run", "--name", spec.name]);
    push(&mut args, &["--label", &format!("{MANAGED_LABEL}=1")]);
    push(
        &mut args,
        &["--label", &format!("{CAMPAIGN_LABEL}={}", spec.campaign.0)],
    );
    push(&mut args, &["--pull", "never"]);
    push(
        &mut args,
        &["--network", if spec.network { "bridge" } else { "none" }],
    );
    push(&mut args, &["--read-only"]);
    push(&mut args, &["--user", CONTAINER_USER]);
    push(&mut args, &["--cap-drop", "ALL"]);
    push(&mut args, &["--security-opt", "no-new-privileges:true"]);
    push(&mut args, &["--ipc", "private"]);
    push(&mut args, &["--pids-limit", &l.pids.to_string()]);
    push(&mut args, &["--memory", &format!("{}m", l.memory_mib)]);
    push(&mut args, &["--memory-swap", &format!("{}m", l.memory_mib)]);
    push(&mut args, &["--cpus", &cpus(l.cpu_millis)]);
    push(&mut args, &["--ulimit", "core=0"]);
    push(&mut args, &["--ulimit", "nofile=1024:1024"]);
    push(
        &mut args,
        &[
            "--tmpfs",
            &format!(
                "{WORKDIR}:rw,exec,nosuid,nodev,size={}m,mode=1777",
                l.scratch_mib
            ),
        ],
    );
    push(
        &mut args,
        &[
            "--tmpfs",
            &format!("/tmp:rw,noexec,nosuid,nodev,size={TMP_MIB}m,mode=1777"),
        ],
    );
    push(&mut args, &["--env", &format!("HOME={WORKDIR}")]);
    push(&mut args, &["--workdir", WORKDIR]);
    push(&mut args, &["--hostname", "qmp"]);
    let mut mount = OsString::from("type=bind,source=");
    mount.push(spec.source.as_os_str());
    mount.push(format!(",target={SOURCE_MOUNT},readonly"));
    args.push("--mount".into());
    args.push(mount);
    push(&mut args, &["--entrypoint", "/bin/sh"]);
    args.push(spec.image.as_str().into());
    push(&mut args, &["-c", BOOTSTRAP, "qmp"]);
    args.extend(spec.argv.iter().map(OsString::from));
    args
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;

    const IMAGE: &str =
        "busybox@sha256:b9598f8c98e24d0ad42c1742c32516772c3aa2151011ebaf639089bd18c605b8";

    fn args(network: bool) -> Vec<String> {
        let image = ImageDigest::try_from(IMAGE.to_owned()).unwrap_or_else(|e| panic!("{e}"));
        let source = PathBuf::from("/data/snapshots/abc/tree");
        let argv = vec![
            "echo".to_owned(),
            "$(id)".to_owned(),
            "; rm -rf /".to_owned(),
        ];
        let spec = ContainerSpec {
            name: "qmp-x",
            campaign: CampaignId(Uuid::nil()),
            image: &image,
            source: &source,
            argv: &argv,
            network,
            limits: ResourceLimits {
                cpu_millis: 1500,
                memory_mib: 256,
                pids: 64,
                timeout_seconds: 10,
                scratch_mib: 32,
            },
        };
        run_args(&spec)
            .into_iter()
            .map(|a| a.into_string().unwrap_or_default())
            .collect()
    }

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn hardening_is_always_present() {
        let a = args(false);
        for (flag, value) in [
            ("--network", "none"),
            ("--user", CONTAINER_USER),
            ("--cap-drop", "ALL"),
            ("--security-opt", "no-new-privileges:true"),
            ("--pull", "never"),
            ("--pids-limit", "64"),
            ("--memory", "256m"),
            ("--memory-swap", "256m"),
            ("--cpus", "1.500"),
            ("--entrypoint", "/bin/sh"),
        ] {
            assert!(has_pair(&a, flag, value), "{flag} {value}");
        }
        assert!(a.contains(&"--read-only".to_owned()));
        assert!(has_pair(
            &a,
            "--mount",
            "type=bind,source=/data/snapshots/abc/tree,target=/src,readonly"
        ));
        assert!(
            a.iter()
                .any(|x| x.starts_with("/work:rw,exec,nosuid,nodev,size=32m"))
        );
        assert!(
            !a.iter()
                .any(|x| x.contains("docker.sock") || x == "--privileged")
        );
    }

    #[test]
    fn step_arguments_follow_the_constant_bootstrap_unmodified() {
        let a = args(false);
        let at = a
            .iter()
            .position(|x| x == IMAGE)
            .unwrap_or_else(|| panic!("image absente"));
        assert_eq!(
            &a[at + 1..],
            &["-c", BOOTSTRAP, "qmp", "echo", "$(id)", "; rm -rf /"]
        );
    }

    #[test]
    fn only_preparation_steps_get_a_network() {
        assert!(has_pair(&args(true), "--network", "bridge"));
        assert!(!args(false).iter().any(|x| x == "bridge" || x == "host"));
    }

    #[test]
    fn mount_sources_with_option_separators_are_refused() {
        assert!(mountable(Path::new("/data/snap/tree")));
        for bad in ["relative/tree", "/a,b", "/a=b", "/a\nb"] {
            assert!(!mountable(Path::new(bad)), "{bad}");
        }
    }
}
