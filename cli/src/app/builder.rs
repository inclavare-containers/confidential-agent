//! Only local builds and on-disk verification require the builder toolchain.
use super::*;
#[cfg(any(feature = "full", test))]
use crate::cli::BuildBackend;

#[cfg(any(feature = "full", test))]
fn docker_builder() -> Command {
    let mut command = Command::new("docker");
    // NBD devices, partition nodes and their locks belong to the host kernel.
    command.args([
        "run",
        "--rm",
        "--init",
        "--privileged",
        "-v",
        "/dev:/dev",
        "-v",
        "/lib/modules:/lib/modules:ro",
        "-v",
        "/run/lock/shelter:/run/lock/shelter",
    ]);
    command
}

#[cfg(any(feature = "full", test))]
const IMAGE: &str = include_str!("../../builder-image.txt");

#[cfg(any(feature = "full", test))]
pub(super) fn build_command(cli: &Cli, prepared: &PreparedConfig) -> Result<Command> {
    if cli.build_backend == BuildBackend::Native {
        return shelter_command(cli, &[]);
    }
    let config = &prepared.rendered_config;
    let recipe: serde_json::Value = serde_yaml::from_slice(&fs::read(config)?)?;
    let artifact = &recipe["artifact"];
    let sources = ["files", "scripts"]
        .into_iter()
        .flat_map(|key| artifact[key].as_array().into_iter().flatten())
        .map(|entry| &entry["source"])
        .chain([
            &artifact["security"]["disk"]["fde_config_file"],
            &artifact["security"]["harden"]["ssh_key"],
            &artifact["container"]["archive"],
        ])
        .filter_map(|value| value.as_str().map(Path::new))
        .chain([config.as_path()])
        .collect::<BTreeSet<_>>();
    let work = &prepared.shelter_work_dir;
    let mut docker = docker_builder();
    docker.arg("--network=host");
    docker.arg("-v").arg(format!("{0}:{0}", work.display()));
    // RPM scriptlets run inside the guest root, where the host work path does not exist.
    docker
        .arg("-v")
        .arg(format!("{}:/tmp", work.join("tmp").display()));
    for source in sources {
        docker.arg("--mount").arg(format!(
            "type=bind,src={0},dst={0},readonly",
            source.display()
        ));
    }
    docker.arg(IMAGE.trim());
    Ok(docker)
}

pub(super) fn verify_command(cli: &Cli, manifest: &Path) -> Result<Command> {
    anyhow::ensure!(
        cfg!(all(feature = "full", target_os = "linux")),
        "disk inspection requires the full Linux edition"
    );
    let manifest = fs::canonicalize(manifest)?;
    #[cfg(any(feature = "full", test))]
    if cli.build_backend == BuildBackend::Docker {
        let scratch = absolute_path_for_state(&cli.state_dir).join("verify-tmp");
        fs::create_dir_all(&scratch)?;
        let mut docker = docker_builder();
        let dir = manifest.parent().context("manifest directory")?;
        docker
            .arg("--network=none")
            .arg("-v")
            .arg(format!("{}:/run/shelter-verify-tmp", scratch.display()))
            .args(["-e", "TMPDIR=/run/shelter-verify-tmp"])
            .arg("-v")
            .arg(format!("{0}:{0}:ro", dir.display()))
            .arg(IMAGE.trim())
            .args(["image", "verify"])
            .arg(manifest)
            .args(["--format", "json"]);
        return Ok(docker);
    }
    shelter_command(
        cli,
        &[
            "image".into(),
            "verify".into(),
            manifest.into(),
            "--format".into(),
            "json".into(),
        ],
    )
}
