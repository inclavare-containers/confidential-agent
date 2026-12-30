use super::commands::{
    a2a_cli_preview_error_kind, aggregate_replica_status, build_debug_ssh_command, cmd_a2a,
    cmd_build, cmd_deploy, cmd_destroy, cmd_image, cmd_inject, collect_image_entries,
    collect_live_status, collect_replica_status, debug_ssh_hint, deploy_shelter_args,
    fetch_daemon_status_from, live_status_table_columns, resolve_debug_ssh_command,
    status_table_columns, status_views, validate_build_start, validate_deploy_start,
    wait_for_daemon_status_from,
};
use super::*;
use crate::cli::{ConnectCommands, ImageArgs, ImageCommands, InitTarget, StatusArgs};
use clap::Parser;
use confidential_agent_core::agent_card_fetch::AgentCardFetchError;
use confidential_agent_core::schema::DAEMON_STATUS_SCHEMA_VERSION;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn test_cli() -> Cli {
    Cli {
        command: Commands::Status(StatusArgs {
            service: None,
            json: false,
            live: false,
        }),
        build_backend: crate::cli::BuildBackend::Native,
        shelter_bin: PathBuf::from("shelter"),
        state_dir: PathBuf::from("/work/.confidential-agent"),
        tools_dir: PathBuf::from("/usr/libexec/cagent/bin"),
    }
}

#[test]
fn a2a_data_collaboration_templates_only_enable_the_deployed_debug_variant() {
    for role in ["analyst", "data-owner"] {
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/e2e/cases/a2a-data-collab/templates")
            .join(format!("{role}.yaml.tmpl"));
        let mut yaml = fs::read_to_string(template).unwrap();
        for (placeholder, value) in [
            ("{{yaml:INSTANCE_TYPE}}", "ecs.g9i.xlarge"),
            ("{{raw:DISK_GB}}", "80"),
            ("{{yaml:REGION}}", "cn-beijing"),
            ("{{yaml:ZONE_ID}}", "cn-beijing-i"),
            ("{{yaml:REFERENCE_VALUES}}", "rekor"),
            ("{{raw:REKOR_BLOCK}}", "  rekor:\n    cosign_key: /project/cosign.key\n    slsa_generator: /project/slsa-generator"),
            ("{{raw:A2A_SIGNING_BLOCK}}", ""),
        ] {
            yaml = yaml.replace(placeholder, value);
        }
        let spec = AgentSpec::from_yaml(&yaml, Path::new("/project")).unwrap();
        assert_eq!(spec.image_variant(), "debug");
        assert_eq!(enabled_build_variants(&spec), vec!["debug"], "{role}");
    }
}

#[test]
fn common_commands_default_to_confidential_agent_yaml() {
    let build = Cli::parse_from(["confidential-agent", "build"]);
    match build.command {
        Commands::Build(args) => assert_eq!(args.spec, PathBuf::from("confidential-agent.yaml")),
        other => panic!("expected build command, got {other:?}"),
    }

    let deploy = Cli::parse_from(["confidential-agent", "deploy"]);
    match deploy.command {
        Commands::Deploy(args) => assert_eq!(args.spec, PathBuf::from("confidential-agent.yaml")),
        other => panic!("expected deploy command, got {other:?}"),
    }

    let validate = Cli::parse_from(["confidential-agent", "spec", "validate"]);
    match validate.command {
        Commands::Spec(SpecArgs {
            command: SpecCommands::Validate { spec, .. },
        }) => assert_eq!(spec, PathBuf::from("confidential-agent.yaml")),
        other => panic!("expected spec validate command, got {other:?}"),
    }

    let key = Cli::parse_from([
        "confidential-agent",
        "key",
        "generate-cosign",
        "--output-key-prefix",
        "./secrets/cosign",
    ]);
    match key.command {
        Commands::Key(KeyArgs {
            command:
                KeyCommands::GenerateCosign {
                    output_key_prefix,
                    force,
                },
        }) => {
            assert_eq!(output_key_prefix, PathBuf::from("./secrets/cosign"));
            assert!(!force);
        }
        other => panic!("expected key generate-cosign command, got {other:?}"),
    }
}

#[test]
fn init_cli_accepts_targets_and_aliases() {
    let openclaw = Cli::parse_from([
        "confidential-agent",
        "init",
        "openclaw",
        "--output-dir",
        "/tmp/init",
        "--force",
        "--non-interactive",
    ]);
    match openclaw.command {
        Commands::Init(args) => {
            assert_eq!(args.target, Some(InitTarget::Openclaw));
            assert_eq!(args.output_dir, PathBuf::from("/tmp/init"));
            assert!(args.force);
            assert!(args.non_interactive);
        }
        other => panic!("expected init command, got {other:?}"),
    }

    let claude = Cli::parse_from(["confidential-agent", "init", "claude-code"]);
    match claude.command {
        Commands::Init(args) => assert_eq!(args.target, Some(InitTarget::Claudecode)),
        other => panic!("expected init command, got {other:?}"),
    }
}

#[test]
fn connect_cli_keeps_bare_mode_and_adds_start_stop() {
    let bare = Cli::parse_from(["confidential-agent", "connect", "--service", "openclaw"]);
    match bare.command {
        Commands::Connect(args) => {
            assert_eq!(args.service.as_deref(), Some("openclaw"));
            assert!(args.command.is_none());
        }
        other => panic!("expected connect command, got {other:?}"),
    }

    let start = Cli::parse_from([
        "confidential-agent",
        "connect",
        "start",
        "--service",
        "openclaw",
        "--ready-json",
        "ready.json",
    ]);
    match start.command {
        Commands::Connect(args) => match args.command {
            Some(ConnectCommands::Start(start)) => {
                assert_eq!(start.service.as_deref(), Some("openclaw"));
                assert_eq!(start.ready_json, PathBuf::from("ready.json"));
            }
            other => panic!("expected connect start, got {other:?}"),
        },
        other => panic!("expected connect command, got {other:?}"),
    }

    let stop = Cli::parse_from([
        "confidential-agent",
        "connect",
        "stop",
        "--ready-json",
        "ready.json",
    ]);
    match stop.command {
        Commands::Connect(args) => match args.command {
            Some(ConnectCommands::Stop(stop)) => {
                assert_eq!(stop.ready_json, PathBuf::from("ready.json"))
            }
            other => panic!("expected connect stop, got {other:?}"),
        },
        other => panic!("expected connect command, got {other:?}"),
    }
}

#[test]
fn ssh_cli_accepts_service_and_trailing_args() {
    let cli = Cli::parse_from([
        "confidential-agent",
        "ssh",
        "openclaw",
        "--",
        "-vv",
        "-L",
        "127.0.0.1:8080:127.0.0.1:8080",
    ]);

    match cli.command {
        Commands::Ssh(args) => {
            assert_eq!(args.service, "openclaw");
            assert_eq!(
                args.ssh_args,
                vec![
                    OsString::from("-vv"),
                    OsString::from("-L"),
                    OsString::from("127.0.0.1:8080:127.0.0.1:8080"),
                ]
            );
        }
        other => panic!("expected ssh command, got {other:?}"),
    }
}

#[test]
fn human_status_tables_hide_internal_generations() {
    let status_columns = status_table_columns();
    assert!(!status_columns.contains(&"MESH"));
    assert!(!status_columns.contains(&"MESH_GEN"));

    let live_columns = live_status_table_columns();
    assert!(!live_columns.contains(&"BOOTSTRAP"));
    assert!(!live_columns.contains(&"MESH_ID"));
}

#[test]
fn timestamped_build_id_adds_run_id_without_changing_service_identity() {
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();

    assert_eq!(
        timestamped_shelter_build_id(&spec, "20260508123045123"),
        "openclaw-agent-release-20260508123045123"
    );
    assert_eq!(shelter_build_id(&spec), "openclaw-agent-release");
}

#[test]
fn build_start_rejects_active_and_deployed_services() {
    let active = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    let mut deployed = active.clone();
    deployed.phase = "deployed".to_string();
    let mut deleted = active.clone();
    deleted.phase = "deleted".to_string();

    assert!(validate_build_start(Some(&active)).is_err());
    assert!(validate_build_start(Some(&deployed)).is_err());
    validate_build_start(Some(&deleted)).unwrap();
    validate_build_start(None).unwrap();
}

#[test]
fn deploy_start_only_accepts_built_or_deleted_current_builds() {
    let mut built = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    built.phase = "built".to_string();
    let mut deleted = built.clone();
    deleted.phase = "deleted".to_string();
    let mut active = built.clone();
    active.phase = "active".to_string();

    validate_deploy_start(Some(&built)).unwrap();
    validate_deploy_start(Some(&deleted)).unwrap();
    assert!(validate_deploy_start(Some(&active)).is_err());
    assert!(validate_deploy_start(None).is_err());
}

#[cfg(feature = "full")]
#[test]
fn failed_deploy_records_attempt_before_apply_and_destroy_uses_it() {
    let _guard = ENV_LOCK.lock().unwrap();
    for initial_phase in ["built", "deleted"] {
        let temp = tempfile::tempdir().unwrap();
        let fake_bin = write_fake_prepare_tools(temp.path());
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        std::env::set_var(
            "PATH",
            format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
        );
        let spec = temp.path().join("openclaw.yaml");
        fs::write(&spec, "schema: confidential-agent/v1\nservice:\n  id: openclaw\n  ports: [18789]\n  connect: [18789]\nbuild:\n  image_name: openclaw-agent\ndeploy:\n  provider: aliyun\n  image_variant: release\n  instance_type: ecs.g8i.xlarge\n  region: cn-beijing\n  zone_id: cn-beijing-l\nattestation:\n  tee: tdx\n  mode: challenge\n  reference_values: sample\nresources: {}\n").unwrap();
        let mut state = local_state("openclaw", vec![18789], vec![ConnectPort::Plain(18789)]);
        state.phase = initial_phase.to_string();
        state.build.image_path = temp.path().join("image.qcow2");
        fs::write(&state.build.image_path, "image").unwrap();
        state.deploy.terraform_dir = Some(temp.path().join("old-terraform"));
        write_state(temp.path(), &state);
        write_manifest(temp.path(), "openclaw", &state.build.build_id);
        let paths = context_paths(temp.path(), "openclaw");
        write_build_result(
            &shelter_build_result_path(&paths.shelter_work_dir, &state.build.build_id),
            &state.build.build_id,
            &state.build.image_path,
        );
        let shelter = temp.path().join("shelter");
        let observed = temp.path().join("state-before-apply.json");
        let argv = temp.path().join("argv");
        write_script(&shelter, &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncase \" $* \" in *' deploy '*) cp '{}' '{}'; exit 42;; esac\n",
            argv.display(), paths.service_state.display(), observed.display()
        ));
        let mut cli = test_cli();
        cli.state_dir = temp.path().to_path_buf();
        cli.shelter_bin = shelter;
        let result = cmd_deploy(
            &cli,
            &DeployArgs {
                image_id: None,
                resume: false,
                spec,
                skip_inject: true,
                render_only: false,
                skip_peering_check: true,
            },
        );
        std::env::set_var("PATH", old_path);
        assert!(format!("{:#}", result.unwrap_err()).contains("shelter exited"));
        let pending: LocalServiceState =
            serde_json::from_slice(&fs::read(observed).unwrap()).unwrap();
        assert_eq!(pending.phase, "deploying");
        assert_eq!(pending.deploy.terraform_dir, None);
        let deploy_args = fs::read_to_string(&argv).unwrap();
        assert!(deploy_args.contains("cloud\nrun\n"));
        assert!(!deploy_args.contains("--no-build\n"));
        let rendered: serde_yaml::Value = serde_yaml::from_str(
            &fs::read_to_string(shelter_runtime_config_path(&paths.rendered_config)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            rendered["targets"]["deploy"]["provider_options"]["terraform_dir"],
            serde_yaml::Value::Null
        );
        assert!(validate_deploy_start(Some(&pending)).is_err());
        assert!(validate_build_start(Some(&pending)).is_err());
        fs::remove_file(shelter_runtime_config_path(&paths.rendered_config)).unwrap();
        cmd_destroy(
            &cli,
            &DestroyArgs {
                service: "openclaw".into(),
            },
        )
        .unwrap();
        let destroy_args = fs::read_to_string(argv).unwrap();
        assert!(destroy_args.contains("cloud\nrm\n"));
        assert!(destroy_args.contains(&format!("rm\n{}\n", pending.deploy.resource_name)));
        assert!(!destroy_args.contains("--terraform-dir\n"));
        assert!(!destroy_args.contains("--config\n"));
        assert_eq!(
            read_service_state_file(&paths.service_state)
                .unwrap()
                .unwrap()
                .phase,
            "deleted"
        );
    }
}

#[test]
fn image_rm_retains_local_service_state_for_deleted_service() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.phase = "deleted".to_string();
    write_state(temp.path(), &service);
    let service_dir = temp.path().join("services/openclaw");
    fs::write(
        service_dir.join("shelter.yaml"),
        "deploy:\n  name: openclaw\n",
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    cmd_image(
        &cli,
        &ImageArgs {
            command: ImageCommands::Rm {
                service: "openclaw".to_string(),
                force: false,
            },
        },
    )
    .unwrap();

    assert!(service_dir.exists());
    assert_eq!(read_service_states(temp.path()).unwrap().len(), 1);
}

#[test]
fn image_rm_rejects_active_service_even_with_force() {
    let temp = tempfile::tempdir().unwrap();
    let service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    write_state(temp.path(), &service);
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    let err = cmd_image(
        &cli,
        &ImageArgs {
            command: ImageCommands::Rm {
                service: "openclaw".to_string(),
                force: true,
            },
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("destroy it before removing"));
    assert!(temp.path().join("services/openclaw/state.json").exists());
}

#[test]
fn image_rm_rejects_unknown_service_phase() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.phase = "failed".to_string();
    write_state(temp.path(), &service);
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    let err = cmd_image(
        &cli,
        &ImageArgs {
            command: ImageCommands::Rm {
                service: "openclaw".to_string(),
                force: true,
            },
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("destroy it before removing"));
    assert!(temp.path().join("services/openclaw/state.json").exists());
}

#[test]
fn image_list_marks_current_build_and_local_image_presence() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.build_id = "openclaw-agent-release-20260508123045123".to_string();
    let paths = context_paths(temp.path(), "openclaw");
    state.build.image_path = paths
        .shelter_work_dir
        .join("images")
        .join(&state.build.build_id)
        .join("image.qcow2");
    write_state(temp.path(), &state);
    fs::create_dir_all(state.build.image_path.parent().unwrap()).unwrap();
    fs::write(&state.build.image_path, "image").unwrap();
    let result_path = shelter_build_result_path(&paths.shelter_work_dir, &state.build.build_id);
    fs::create_dir_all(result_path.parent().unwrap()).unwrap();
    fs::write(
        result_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": state.build.build_id,
            "image_path": state.build.image_path,
            "reference_value": null,
            "rekor_value": null
        }))
        .unwrap(),
    )
    .unwrap();

    let debug = shelter_build_result_path(&paths.shelter_work_dir, "debug-previous");
    fs::create_dir_all(debug.parent().unwrap()).unwrap();
    let disk = paths
        .shelter_work_dir
        .join("images/debug-previous/disk.qcow2");
    fs::create_dir_all(disk.parent().unwrap()).unwrap();
    fs::write(&disk, "debug").unwrap();
    write_json_atomic(
        &debug,
        &serde_json::json!({"tag":"debug-previous","image_path":disk}),
    )
    .unwrap();

    let entries = collect_image_entries(temp.path()).unwrap();

    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].image_path, disk);
    assert!(!entries[1].current);
    assert_eq!(entries[0].service_id, "openclaw");
    assert_eq!(entries[0].phase.as_deref(), Some("built"));
    assert!(entries[0].current);
    assert!(entries[0].image_present);
    assert_eq!(entries[0].image_size, Some(5));
}

#[test]
fn image_list_includes_published_image_status() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.build_id = "openclaw-agent-release-20260602112233".to_string();
    let paths = context_paths(temp.path(), "openclaw");
    state.build.image_path = paths
        .shelter_work_dir
        .join("images")
        .join(&state.build.build_id)
        .join("image.qcow2");
    fs::create_dir_all(state.build.image_path.parent().unwrap()).unwrap();
    fs::write(&state.build.image_path, "image").unwrap();
    let source_sha256 = sha256_file(&state.build.image_path).unwrap();
    state.build.published.insert(
        "aliyun/cn-beijing/release/build/sha".to_string(),
        test_published_image(&state.build.build_id, &source_sha256),
    );
    write_state(temp.path(), &state);
    let result_path = shelter_build_result_path(&paths.shelter_work_dir, &state.build.build_id);
    fs::create_dir_all(result_path.parent().unwrap()).unwrap();
    write_build_result(&result_path, &state.build.build_id, &state.build.image_path);

    let entries = collect_image_entries(temp.path()).unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].published.as_deref(),
        Some("123456/cn-beijing:m-2ze123abc(avl)")
    );
}

#[test]
fn image_publish_unpublish_and_prune_args_parse() {
    let publish = Cli::parse_from([
        "confidential-agent",
        "image",
        "publish",
        "openclaw",
        "--region",
        "cn-beijing",
        "--variant",
        "release",
        "--no-wait",
    ]);
    match publish.command {
        Commands::Image(ImageArgs {
            command: ImageCommands::Publish(args),
        }) => {
            assert_eq!(args.service.as_deref(), Some("openclaw"));
            assert_eq!(args.region.as_deref(), Some("cn-beijing"));
            assert_eq!(args.variant.as_deref(), Some("release"));
            assert!(args.no_wait);
        }
        other => panic!("expected image publish, got {other:?}"),
    }

    let unpublish = Cli::parse_from([
        "confidential-agent",
        "image",
        "unpublish",
        "openclaw",
        "--image-id",
        "m-2ze123abc",
        "--force",
    ]);
    match unpublish.command {
        Commands::Image(ImageArgs {
            command: ImageCommands::Unpublish(args),
        }) => {
            assert_eq!(args.service, "openclaw");
            assert_eq!(args.image_id.as_deref(), Some("m-2ze123abc"));
            assert!(args.force);
        }
        other => panic!("expected image unpublish, got {other:?}"),
    }

    let prune = Cli::parse_from(["confidential-agent", "image", "prune", "--dry-run"]);
    match prune.command {
        Commands::Image(ImageArgs {
            command: ImageCommands::Prune(args),
        }) => {
            assert!(args.dry_run);
            assert!(!args.all);
        }
        other => panic!("expected image prune, got {other:?}"),
    }
}

#[test]
fn local_state_without_published_fields_deserializes_with_defaults() {
    let json = r#"{
      "schema": "confidential-agent/service-state/v1",
      "service_id": "openclaw",
      "generation": 1,
      "phase": "built",
      "spec": {"path": "/spec.yaml", "sha256": "abc"},
      "build": {
        "build_id": "openclaw-agent-release",
        "image_name": "openclaw-agent",
        "variant": "release",
        "image_path": "/state/image.qcow2",
        "images_dir": "/state/images",
        "cache_dir": "/state/cache"
      },
      "deploy": {
        "provider": "aliyun",
        "run_id": "",
        "resource_name": "",
        "tee": "tdx"
      },
      "service": {"ports": [18789], "connect": [18789]},
      "resources": {},
      "mesh_generation": 0,
      "reference_values": "sample"
    }"#;

    let state: LocalServiceState = serde_json::from_str(json).unwrap();

    assert!(!state.build.remote);
    assert!(state.build.published.is_empty());
    assert!(state.deploy.published_image_id.is_none());
}

#[test]
fn status_view_separates_phase_from_local_image_presence() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "deleted".to_string();
    state.deploy.public_ip = None;
    state.deploy.private_ip = None;
    write_state(temp.path(), &state);

    let views = status_views(temp.path(), &[state]);

    assert_eq!(views[0].phase, "deleted");
    assert!(!views[0].local_image.present);
    assert!(!views[0].cloud.present);
    assert_eq!(views[0].cloud.run_id, None);
    assert_eq!(views[0].cloud.resource_name, None);
    assert_eq!(views[0].cloud.public_ip, None);
    assert_eq!(views[0].cloud.tee, None);
}

pub(super) fn local_state(
    service_id: &str,
    ports: Vec<u16>,
    connect: Vec<ConnectPort>,
) -> LocalServiceState {
    LocalServiceState {
            schema: LOCAL_SERVICE_STATE_SCHEMA_VERSION.to_string(),
            service_id: service_id.to_string(),
            generation: 1,
            phase: "active".to_string(),
            attestation_mode: "challenge".to_string(),
            spec: LocalSpecState {
                path: PathBuf::from("/spec.yaml"),
                sha256: "spec".to_string(),
            },
            build: LocalBuildState {
                build_id: format!("{service_id}-agent-release"),
                image_name: format!("{service_id}-agent"),
                variant: "release".to_string(),
                image_path: PathBuf::from(format!(
                    "/work/.confidential-agent/services/{service_id}/shelter/images/{service_id}-agent-release/image-{service_id}-agent-release.qcow2"
                )),
                images_dir: PathBuf::from("/work/.confidential-agent/services/test/artifacts"),
                cache_dir: PathBuf::from("/work/.confidential-agent/services/test/cache"),
                debug_ssh: None,
                sample_rv: None,
                rekor_meta: None,
                remote: false,
                published: BTreeMap::new(),
            },
            deploy: LocalDeployState {
                provider: "aliyun".to_string(),
                run_id: "20260429201011".to_string(),
                resource_name: format!("{service_id}-20260429201011"),
                terraform_dir: None,
                image_source: None,
                image_import_name: None,
                bucket: None,
                instance_id: None,
                security_group_id: None,
                private_ip: Some("10.0.1.20".to_string()),
                public_ip: Some("39.0.0.1".to_string()),
                tee: "tdx".to_string(),
                published_image_id: None,
                instance_ids: Vec::new(),
                instance_private_ips: Vec::new(),
                instance_public_ips: Vec::new(),
                slb_vip: None,
            },
            service: LocalServiceNetwork {
                ports,
                connect,
                mcp_ports: Vec::new(),
            },
            gateway_identity: Some(LocalGatewayIdentity {
                public_key: "pub".to_string(),
                private_key_path: PathBuf::from(format!(
                    "/work/.confidential-agent/services/{service_id}/secrets/gateway_identity.seed"
                )),
            }),
            resources: BTreeMap::new(),
            mesh_generation: 0,
            reference_values: "sample".to_string(),
        }
}

fn write_state(state_dir: &Path, state: &LocalServiceState) {
    let service_dir = state_dir.join("services").join(&state.service_id);
    fs::create_dir_all(&service_dir).unwrap();
    fs::write(
        service_dir.join("state.json"),
        serde_json::to_string_pretty(state).unwrap(),
    )
    .unwrap();
}

fn write_manifest(state_dir: &Path, service_id: &str, build_id: &str) {
    let service_dir = state_dir.join("services").join(service_id);
    fs::create_dir_all(&service_dir).unwrap();
    let shelter_work_dir = service_dir.join("shelter");
    let manifest = BuildManifest {
        preparation_dir: None,
        runtime_contract: None,
        deployment: None,
        ssh: None,
        image: None,
        service_id: service_id.to_string(),
        shelter_build_id: build_id.to_string(),
        shelter_work_dir: shelter_work_dir.clone(),
        build_result: shelter_build_result_path(&shelter_work_dir, build_id),
        deploy_result: shelter_deploy_result_path(&service_dir.join("terraform").join(build_id)),
        shelter_config: service_dir.join("shelter.yaml"),
        agentd_bin: PathBuf::from("/bin/confidential-agentd"),
        agentd_service: PathBuf::from("/etc/systemd/system/confidential-agentd.service"),
        gateway_bin: PathBuf::from("/bin/cai-gateway"),
        gateway_service: PathBuf::from("/etc/systemd/system/cai-gateway.service"),
        tng_service: PathBuf::from("/etc/systemd/system/trusted-network-gateway.service"),
        fde_config_file: PathBuf::from("/build/fde.toml"),
        policy_default: PathBuf::from("/build/default.rego"),
        policy_local_dev: PathBuf::from("/build/local-dev.rego"),
        images_dir: service_dir.join("artifacts"),
        cache_dir: service_dir.join("cache"),
        guest_setup_script: None,
        extra_files: Vec::new(),
        debug_ssh: None,
        variants: BTreeMap::new(),
    };
    fs::write(
        service_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn test_published_image(build_id: &str, source_sha256: &str) -> PublishedImage {
    PublishedImage {
        account_id: "123456".into(),
        manifest_digest: format!("sha256:{}", "a".repeat(64)),
        provider: "aliyun".to_string(),
        region: "cn-beijing".to_string(),
        variant: "release".to_string(),
        build_id: build_id.to_string(),
        source_sha256: source_sha256.to_string(),
        source_size: 5,
        status: "available".to_string(),
        image_name: format!("ca-pub-openclaw-release-{build_id}"),
        image_id: Some("m-2ze123abc".to_string()),
        import_task_id: Some("t-import".to_string()),
        bucket: Some("ca-images-cn-beijing-test".to_string()),
        object_key: Some("confidential-agent/images/openclaw/release/image.qcow2".to_string()),
        created_at: "2026-06-02T00:00:00Z".to_string(),
        updated_at: "2026-06-02T00:00:00Z".to_string(),
        oss_cleaned: true,
        exported: false,
        owned: true,
        import_token: "test-import".into(),
        retiring: false,
        import_snapshot_ids: Vec::new(),
        error: None,
    }
}

fn write_build_result(build_result: &Path, build_id: &str, image_path: &Path) {
    fs::create_dir_all(build_result.parent().unwrap()).unwrap();
    fs::write(
        build_result,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": build_id,
            "artifact": {
                "manifest_sha256":"sha256:test", "manifest_digest":format!("sha256:{}", "a".repeat(64)),
                "source_sha256": hex_encode(&Sha256::digest(b"image")), "source_size":5,
            },
            "image_path": image_path,
            "reference_value": null,
            "rekor_value": null
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn state_dir_lock_serializes_concurrent_writers() {
    let temp = tempfile::tempdir().unwrap();
    let first = lock_state_dir(temp.path()).unwrap();
    let state_dir = temp.path().to_path_buf();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();

    let waiter = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _second = lock_state_dir(&state_dir).unwrap();
        done_tx.send(()).unwrap();
    });

    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(first);
    done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    waiter.join().unwrap();
}

#[test]
fn service_operation_lock_serializes_one_identity_and_allows_independent_services() {
    let temp = tempfile::tempdir().unwrap();
    let first = lock_service_operation(temp.path(), "agent-a").unwrap();
    let _independent = lock_service_operation(temp.path(), "agent-b").unwrap();
    let state_dir = temp.path().to_path_buf();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _second = lock_service_operation(&state_dir, "agent-a").unwrap();
        done_tx.send(()).unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(first);
    done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    waiter.join().unwrap();
}

#[test]
fn image_cleanup_waits_for_consumers_to_commit_their_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let first = lock_image_operation(temp.path(), "cn-beijing", "m-shared", true).unwrap();
    let second = lock_image_operation(temp.path(), "cn-beijing", "m-shared", true).unwrap();
    let _independent = lock_image_operation(temp.path(), "cn-beijing", "m-other", false).unwrap();
    let state_dir = temp.path().to_path_buf();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _cleanup = lock_image_operation(&state_dir, "cn-beijing", "m-shared", false).unwrap();
        done_tx.send(()).unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(first);
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(second);
    done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    waiter.join().unwrap();
}

#[test]
fn json_atomic_write_replaces_local_state_content() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("services/openclaw/state.json");

    write_json_atomic(&path, &serde_json::json!({"generation": 1})).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    write_json_atomic(&path, &serde_json::json!({"generation": 2})).unwrap();

    let content = fs::read_to_string(&path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();

    assert_eq!(parsed["generation"], 2);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(!path.with_extension("confidential-agent.tmp").exists());
}

#[test]
fn local_state_reader_rejects_schema_before_full_parse() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema": "confidential-agent/service-state/v0"
        }))
        .unwrap(),
    )
    .unwrap();

    let err = read_service_state_file(&path).unwrap_err();

    assert!(err
        .to_string()
        .contains("unsupported local service state schema"));
}

#[test]
fn fetch_daemon_status_reads_readonly_status_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0u8; 1024];
            let read = stream.read(&mut chunk).unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let request = std::str::from_utf8(&request).unwrap();
        assert!(request.starts_with("GET /status HTTP/1.1"));
        let body = serde_json::to_string(&DaemonStatus {
            schema: DAEMON_STATUS_SCHEMA_VERSION.to_string(),
            service_id: "openclaw".to_string(),
            phase: "running".to_string(),
            bootstrap_generation: 3,
            mesh_generation: 2,
            applied_resources: BTreeMap::new(),
            mesh_fingerprint: Some("abc123".to_string()),
            app_ready: true,
            mesh_ready: true,
            debug_ssh_ready: true,
            a2a_peers: BTreeMap::new(),
            last_error: None,
        })
        .unwrap();
        write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let status = fetch_daemon_status_from("127.0.0.1", port, Duration::from_secs(1)).unwrap();

    assert_eq!(status.service_id, "openclaw");
    assert_eq!(status.phase, "running");
    assert!(status.app_ready);
    assert!(status.mesh_ready);
    server.join().unwrap();
}

#[test]
fn wait_for_daemon_status_retries_until_status_is_ready() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for attempt in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0u8; 1024];
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            if attempt == 0 {
                write!(
                    stream,
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"error\":\"not ready\"}}"
                )
                .unwrap();
            } else {
                let body = serde_json::to_string(&DaemonStatus {
                    schema: DAEMON_STATUS_SCHEMA_VERSION.to_string(),
                    service_id: "openclaw".to_string(),
                    phase: "resources-applied".to_string(),
                    bootstrap_generation: 1,
                    mesh_generation: 0,
                    applied_resources: BTreeMap::new(),
                    mesh_fingerprint: None,
                    app_ready: false,
                    mesh_ready: false,
                    debug_ssh_ready: false,
                    a2a_peers: BTreeMap::new(),
                    last_error: None,
                })
                .unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
            stream.flush().unwrap();
        }
    });

    let status = wait_for_daemon_status_from(
        "127.0.0.1",
        port,
        Duration::from_secs(1),
        Duration::from_millis(10),
    )
    .unwrap();

    assert_eq!(status.service_id, "openclaw");
    assert_eq!(status.phase, "resources-applied");
    server.join().unwrap();
}

fn write_script(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    set_mode(path, 0o755).unwrap();
}

fn write_fake_shelter(path: &Path, log: &Path) {
    write_script(
        path,
        &format!(
            r#"#!/usr/bin/env python3.11
import json
import os
import re
import sys

args = sys.argv[1:]
with open("{log}", "a", encoding="utf-8") as fh:
    fh.write(json.dumps(args) + "\n")

def arg_after(flag):
    try:
        return args[args.index(flag) + 1]
    except (ValueError, IndexError):
        return ""

work_dir = arg_after("--work-dir")
if "build" in args:
    image_id = arg_after("--tag")
    # Mainline publishes immutable records through images/<id> symlinks.
    image_dir = os.path.join(work_dir, "records", image_id)
    os.makedirs(image_dir, exist_ok=True)
    os.makedirs(os.path.join(work_dir, "images"), exist_ok=True)
    alias = os.path.join(work_dir, "images", image_id)
    if not os.path.lexists(alias):
        os.symlink(os.path.join("..", "records", image_id), alias)
    image_path = os.path.join(image_dir, f"image-{{image_id}}.qcow2")
    with open(image_path, "w", encoding="utf-8") as fh:
        fh.write("image")
    reference = os.path.join(image_dir, "reference-values.json")
    with open(reference, "w", encoding="utf-8") as fh:
        json.dump({{"measurement.uki.SHA-384": ["a" * 96]}}, fh)
    with open(os.path.join(image_dir, "artifact-manifest.json"), "w") as fh:
        json.dump({{"manifest_digest": "sha256:" + "a"*64, "outputs":[{{"role":"disk","path":os.path.basename(image_path),"digest":"sha256:"+"b"*64,"size":5}}]}}, fh)
    print(json.dumps({{"tag": image_id, "image_path": image_path, "reference_value_file": reference}}))
    sys.exit(0)

if "inspect" in args:
    with open(os.path.join(work_dir, "test-instance-status.json"), encoding="utf-8") as fh:
        print(fh.read())
    sys.exit(0)

if "run" in args:
    name = arg_after("--name")
    terraform_dir = os.path.join(work_dir, "deploy", "a" * 64)
    with open(os.path.join(work_dir, "test-instance-status.json"), "w", encoding="utf-8") as fh:
        json.dump({{"schema": "io.shelter.instance-status", "id": "a" * 64,
                   "name": name, "location": "remote"}}, fh)
    os.makedirs(terraform_dir, exist_ok=True)
    with open(os.path.join(terraform_dir, "deploy-result.json"), "w", encoding="utf-8") as fh:
        json.dump({{
            "deployment_id": "a" * 64,
            "deploy": {{
                "name": name,
                "provider_instance_id": "i-test",
                "public_ip": "203.0.113.42",
                "private_ip": "10.0.1.20",
                "outputs": {{"security_group_id": "sg-test"}},
            }},
        }}, fh)
    sys.exit(0)

sys.exit(0)
"#,
            log = log.display()
        ),
    );
}

#[test]
fn effective_shelter_bin_prefers_packaged_binary_when_default_is_used() {
    let _guard = ENV_LOCK.lock().unwrap();
    std::env::remove_var("CA_SHELTER_BIN");
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("usr-bin-shelter");
    let second = temp.path().join("usr-local-bin-shelter");
    write_script(&first, "#!/bin/sh\nexit 0\n");
    write_script(&second, "#!/bin/sh\nexit 0\n");

    let cli = test_cli();
    assert_eq!(
        effective_shelter_bin_from_candidates(&cli, &[first.clone(), second]),
        first
    );
}

#[test]
fn effective_shelter_bin_respects_explicit_env_override() {
    let _guard = ENV_LOCK.lock().unwrap();
    std::env::set_var("CA_SHELTER_BIN", "shelter");
    let temp = tempfile::tempdir().unwrap();
    let preferred = temp.path().join("preferred-shelter");
    write_script(&preferred, "#!/bin/sh\nexit 0\n");

    let cli = test_cli();
    assert_eq!(
        effective_shelter_bin_from_candidates(&cli, &[preferred]),
        PathBuf::from("shelter")
    );
    std::env::remove_var("CA_SHELTER_BIN");
}

fn write_fake_prepare_tools(temp: &Path) -> PathBuf {
    let current = std::env::current_exe().unwrap();
    let agentd = current.parent().unwrap().join("confidential-agentd");
    fs::write(&agentd, "#!/bin/sh\nprintf '%s\\n' '{\"schema_version\":\"confidential-agent/guest-runtime/v1\",\"bootstrap_schema\":\"confidential-agent/bootstrap/v1\",\"version\":\"0.1.0\",\"capabilities\":[\"external-fde-v1\",\"resources-v1\",\"mesh-client-ports-v1\",\"mesh-client-ports-v2\"]}'\n").unwrap();
    set_mode(&agentd, 0o755).unwrap();
    let bin_dir = temp.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    for tool in ["attestation-challenge-client", "cosign", "tng"] {
        write_script(&bin_dir.join(tool), "#!/bin/sh\nexit 0\n");
    }
    bin_dir
}

fn write_mesh_bundle(
    state_dir: &Path,
    services: Vec<LocalServiceState>,
    sample: BTreeMap<String, serde_json::Value>,
) {
    let bundle = render_mesh_bundle(
        &services,
        &ReferenceValueArtifacts {
            sample,
            rekor: BTreeMap::new(),
        },
        1,
    );
    fs::write(
        state_dir.join("mesh-bundle.json"),
        serde_json::to_string_pretty(&bundle).unwrap(),
    )
    .unwrap();
}

#[test]
fn cryptpilot_fde_config_matches_current_schema() {
    let config = cryptpilot_fde_config();

    assert!(config.contains("[rootfs]"));
    assert!(config.contains("delta_location = \"disk-persist\""));
    assert!(config.contains("delta_backend = \"dm-snapshot\""));
    assert!(config.contains("[delta]"));
    assert!(config.contains("integrity = false"));
    assert!(config.contains("[delta.encrypt.exec]"));
    assert!(config.contains("command = \"/bin/sh\""));
    assert!(config.contains(
        "args = [\"-c\", \"CA_SECRET_WAIT_TIMEOUT_SEC=210 /usr/local/bin/confidential-agentd initrd-fetch >/dev/console 2>&1 && /bin/cat /run/cai/secrets/disk_key\"]"
    ));
    assert!(!config.contains("initrd-fetch 1>&2"));
    assert!(!config.contains("rw_overlay"));
    assert!(!config.contains("[data]"));
}

#[test]
fn deploy_args_use_positional_build_id_without_cloud_image_override() {
    let prepared = PreparedConfig {
        image: None,
        rendered_config: PathBuf::from("/state/shelter.yaml"),
        shelter_build_id: "cai-e2e-agent-release".to_string(),
        shelter_work_dir: PathBuf::from("/state/shelter-work"),
        build_result: PathBuf::from(
            "/state/shelter-work/images/cai-e2e-agent-release/build-result.json",
        ),
        deploy_result: PathBuf::from(
            "/state/shelter-work/deploy/cai-e2e-agent-release/deploy-result.json",
        ),
        deploy_names: None,
        terraform_dir: None,
        debug_ssh: None,
        cloud_image_id: None,
    };

    let args = deploy_shelter_args(&prepared);

    assert_eq!(args[0], OsStr::new("--work-dir"));
    assert_eq!(args[1], OsStr::new("/state/shelter-work"));
    assert_eq!(args[2], "cloud");
    assert_eq!(args[3], "run");
    assert_eq!(args[4], OsStr::new("cai-e2e-agent-release"));
    assert!(!args.iter().any(|arg| arg == OsStr::new("--image-id")));
    assert!(!args.iter().any(|arg| arg == OsStr::new("--cloud-image-id")));
    assert!(!args.iter().any(|arg| arg == OsStr::new("-d")));
    assert!(!args.iter().any(|arg| arg == OsStr::new("--no-build")));
    assert!(args.windows(2).any(|pair| pair == ["--target", "deploy"]));
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "--name" && pair[1] == OsStr::new(&prepared.shelter_build_id)));
}

#[test]
fn deploy_args_use_the_project_without_overriding_managed_state() {
    let prepared = PreparedConfig {
        image: None,
        rendered_config: PathBuf::from("/state/shelter.yaml"),
        shelter_build_id: "cai-e2e-agent-debug".to_string(),
        shelter_work_dir: PathBuf::from("/state/shelter-work"),
        build_result: PathBuf::from(
            "/state/shelter-work/images/cai-e2e-agent-debug/build-result.json",
        ),
        deploy_result: PathBuf::from(
            "/state/services/openclaw/terraform/20260506130000/deploy-result.json",
        ),
        deploy_names: None,
        terraform_dir: Some(PathBuf::from(
            "/state/services/openclaw/terraform/20260506130000",
        )),
        debug_ssh: None,
        cloud_image_id: None,
    };

    let args = deploy_shelter_args(&prepared);

    assert!(args
        .windows(2)
        .any(|pair| pair == ["-c", "/state/shelter-runtime.yaml"]));
    assert!(!args.iter().any(|arg| arg == "--terraform-dir"));
}

#[test]
fn managed_shelter_commands_share_cloud_credentials_and_native_tool_path() {
    let _guard = ENV_LOCK.lock().unwrap();
    let names = [
        "ALICLOUD_ACCESS_KEY",
        "ALICLOUD_SECRET_KEY",
        "ALICLOUD_STS_TOKEN",
    ];
    let previous: Vec<_> = names.iter().map(std::env::var_os).collect();
    for (name, value) in names
        .iter()
        .zip(["test-access", "test-secret", "test-token"])
    {
        std::env::set_var(name, value);
    }
    let cli = test_cli();
    let results: Vec<_> = ["run", "rm", "network", "start", "stop"]
        .into_iter()
        .map(|subcommand| {
            let command = shelter_command(&cli, &["cloud".into(), subcommand.into()]).unwrap();
            let envs: BTreeMap<_, _> = command
                .get_envs()
                .map(|(key, value)| (key.to_os_string(), value.map(OsStr::to_os_string)))
                .collect();
            envs.get(OsStr::new("ALICLOUD_ACCESS_KEY")) == Some(&Some("test-access".into()))
                && envs.get(OsStr::new("ALIBABA_CLOUD_SECURITY_TOKEN"))
                    == Some(&Some("test-token".into()))
                && envs
                    .get(OsStr::new("PATH"))
                    .and_then(|value| value.as_ref())
                    .is_some_and(|value| {
                        std::env::split_paths(value)
                            .any(|path| path == Path::new("/usr/libexec/shelter/bin"))
                    })
        })
        .collect();
    let local = shelter_command(&cli, &["build".into(), "--tag".into(), "inspect".into()]).unwrap();
    let local_injects_credentials = local
        .get_envs()
        .any(|(key, value)| key == "ALICLOUD_ACCESS_KEY" && value.is_some());
    for (name, value) in names.iter().zip(previous) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    assert!(results.into_iter().all(|valid| valid));
    assert!(!local_injects_credentials);
}

#[test]
fn build_runs_all_enabled_variants_and_records_manifest_entries() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ssh: true
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
    debug:
      enabled: true
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let shelter = temp.path().join("fake-shelter");
    let log = temp.path().join("shelter.log");
    write_fake_shelter(&shelter, &log);
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    cli.shelter_bin = shelter;

    cmd_build(
        &cli,
        &BuildArgs {
            spec: spec.clone(),
            render_only: false,
        },
    )
    .unwrap();
    std::env::set_var("PATH", &old_path);

    let invocations = fs::read_to_string(&log).unwrap();
    assert!(invocations.contains("openclaw-agent-release-"));
    assert!(invocations.contains("openclaw-agent-debug-"));
    let manifest_path = cli.state_dir.join("services/openclaw/manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert!(manifest["variants"]["release"]["shelter_build_id"]
        .as_str()
        .unwrap()
        .starts_with("openclaw-agent-release-"));
    assert!(manifest["variants"]["debug"]["shelter_build_id"]
        .as_str()
        .unwrap()
        .starts_with("openclaw-agent-debug-"));
    assert_eq!(manifest["runtime_contract"]["min_disk_gb"], 32);

    // Neither preview nor a partially successful multi-variant build may alter
    // the committed manifest, state, assets, config, or deployable image.
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let paths = context_paths(&cli.state_dir, "openclaw");
    let committed = [
        paths.manifest.clone(),
        paths.service_state.clone(),
        paths.rendered_config.clone(),
        PathBuf::from(manifest["agentd_bin"].as_str().unwrap()),
    ];
    let contents: Vec<_> = committed
        .iter()
        .map(|path| fs::read(path).unwrap())
        .collect();
    let saved_spec = fs::read_to_string(&spec).unwrap();
    let image = latest_built_image(&cli.state_dir, &AgentSpec::from_path(&spec).unwrap()).unwrap();
    fs::write(&spec, saved_spec.replace("18789", "19999")).unwrap();
    cmd_build(
        &cli,
        &BuildArgs {
            spec: spec.clone(),
            render_only: true,
        },
    )
    .unwrap();
    for (path, content) in committed.iter().zip(&contents) {
        assert_eq!(
            &fs::read(path).unwrap(),
            content,
            "preview changed {}",
            path.display()
        );
    }
    let script = fs::read_to_string(&cli.shelter_bin).unwrap();
    fs::write(
        &cli.shelter_bin,
        script.replace(
            "image_id = arg_after(\"--tag\")",
            "image_id = arg_after(\"--tag\")\n    if '-debug-' in image_id: sys.exit(42)",
        ),
    )
    .unwrap();
    assert!(cmd_build(
        &cli,
        &BuildArgs {
            spec: spec.clone(),
            render_only: false
        }
    )
    .is_err());
    for (path, content) in committed.iter().zip(&contents) {
        assert_eq!(
            &fs::read(path).unwrap(),
            content,
            "failed build changed {}",
            path.display()
        );
    }
    assert_eq!(
        latest_built_image(&cli.state_dir, &AgentSpec::from_path(&spec).unwrap()).unwrap(),
        image
    );
    fs::write(
        &cli.shelter_bin,
        script.replace("\"a\" * 96", "\"invalid\""),
    )
    .unwrap();
    assert!(cmd_build(
        &cli,
        &BuildArgs {
            spec: spec.clone(),
            render_only: false
        }
    )
    .is_err());
    for (path, content) in committed.iter().zip(&contents) {
        assert_eq!(
            &fs::read(path).unwrap(),
            content,
            "invalid build result changed {}",
            path.display()
        );
    }
    fs::write(&spec, saved_spec).unwrap();
    // Deployment reuses the exact saved guest assets and project directory.
    let prepared = prepare(
        &cli,
        &cli.state_dir,
        &spec,
        PrepareOptions {
            include_deploy: true,
            build_id: Some(manifest["shelter_build_id"].as_str().unwrap().into()),
            image_variant: Some("release".into()),
            ..PrepareOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        prepared.rendered_config,
        PathBuf::from(manifest["shelter_config"].as_str().unwrap())
    );
    assert_eq!(fs::read(&prepared.rendered_config).unwrap(), contents[2]);
    let runtime: serde_yaml::Value =
        serde_yaml::from_slice(&fs::read(prepared.runtime_config()).unwrap()).unwrap();
    assert_eq!(runtime["default_target"], "deploy");
    assert!(runtime.get("artifact").is_none());
    let deployed = read_build_manifest(&paths.manifest).unwrap();
    let pinned = deployed.ssh.unwrap().command("192.0.2.1", &[]);
    assert_eq!(pinned.private_key, paths.secrets_dir.join("ssh_client"));
    assert_eq!(
        fs::read(PathBuf::from(manifest["agentd_bin"].as_str().unwrap())).unwrap(),
        contents[3]
    );
    std::env::set_var("PATH", &old_path);
}

#[test]
fn build_render_only_ignores_peerings_and_keeps_selected_variant_rendered_config() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
    debug:
      enabled: true
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "203.0.113.10/32".to_string(),
            scope: Vec::new(),
            note: None,
            added_at: None,
            added_by: None,
        }],
    }
    .write_to_path(&cli.state_dir.join("peerings.yaml"))
    .unwrap();

    cmd_build(
        &cli,
        &BuildArgs {
            spec,
            render_only: true,
        },
    )
    .unwrap();
    std::env::set_var("PATH", old_path);

    let service = cli.state_dir.join("services/openclaw");
    assert!(!service.join("manifest.json").exists());
    let attempt = fs::read_dir(service.join("build-attempts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let rendered = fs::read_to_string(attempt.join("release/shelter.yaml")).unwrap();
    assert!(!rendered.contains("variants:"));
    assert!(!rendered.contains("resize:"));
    assert!(!rendered.contains("deploy:"));
    assert!(!rendered.contains("security_group_ports:"));
    assert!(!rendered.contains("control_8006_peer_203_0_113_10_32"));
    assert!(!rendered.contains("name: debug"));
}

#[cfg(feature = "full")]
#[test]
fn deploy_render_only_includes_operator_peering_security_group_rules() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let shelter = temp.path().join("fake-shelter");
    let log = temp.path().join("shelter.log");
    write_fake_shelter(&shelter, &log);
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    cli.shelter_bin = shelter;

    cmd_build(
        &cli,
        &BuildArgs {
            spec: spec.clone(),
            render_only: false,
        },
    )
    .unwrap();
    let err = cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec: spec.clone(),
            skip_inject: false,
            render_only: false,
            skip_peering_check: false,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("no operator peering"));

    PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "203.0.113.10/32".to_string(),
            scope: Vec::new(),
            note: None,
            added_at: None,
            added_by: None,
        }],
    }
    .write_to_path(&cli.state_dir.join("peerings.yaml"))
    .unwrap();

    cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec,
            skip_inject: true,
            render_only: true,
            skip_peering_check: false,
        },
    )
    .unwrap();
    std::env::set_var("PATH", old_path);

    let rendered =
        fs::read_to_string(cli.state_dir.join("services/openclaw/shelter-runtime.yaml")).unwrap();
    let runtime: serde_yaml::Value = serde_yaml::from_str(&rendered).unwrap();
    assert_eq!(runtime["default_target"], "deploy");
    assert!(runtime.get("artifact").is_none());
    let build = fs::read_to_string(cli.state_dir.join("services/openclaw/shelter.yaml")).unwrap();
    assert!(!build.contains("user_data:"));
    assert!(!build.contains("targets:"));
    assert!(rendered.contains("deploy:"));
    assert!(rendered.contains("provider: terraform-alicloud"));
    assert!(rendered.contains("tee: tdx"));
    assert!(!rendered.contains("security_group_ports:"));
    assert!(!rendered.contains("security_group_allowed_cidr:"));
    assert!(!rendered.contains("tdx: true"));
    assert!(rendered.contains("control_8006_peer_203_0_113_10_32"));
    assert!(rendered.contains("status_8088_peer_203_0_113_10_32"));
    assert!(rendered.contains("connect_18789_peer_203_0_113_10_32"));
}

#[test]
fn render_service_config_from_state_refreshes_peering_rules_without_rebuild() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let spec_path = temp.path().join("openclaw.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.spec.sha256 = sha256_file(&spec_path).unwrap();
    state.spec.path = spec_path;
    state.deploy.terraform_dir = Some(
        state_dir
            .join("services")
            .join("openclaw")
            .join("terraform")
            .join("active"),
    );
    state.deploy.image_import_name = Some("openclaw-agent-release-20260429201011".to_string());
    write_state(&state_dir, &state);
    write_manifest(&state_dir, "openclaw", &state.build.build_id);

    PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "203.0.113.10/32".to_string(),
            scope: Vec::new(),
            note: None,
            added_at: None,
            added_by: None,
        }],
    }
    .write_to_path(&state_dir.join("peerings.yaml"))
    .unwrap();
    render_service_config_from_state(&state_dir, &state, Vec::new()).unwrap();
    let rendered =
        fs::read_to_string(state_dir.join("services/openclaw/shelter-runtime.yaml")).unwrap();
    assert!(rendered.contains("deploy:"));
    assert!(rendered.contains("control_8006_peer_203_0_113_10_32"));
    assert!(rendered.contains("connect_18789_peer_203_0_113_10_32"));

    // Editing the source is a future deployment request, not a mesh update.
    let source = fs::read_to_string(&state.spec.path).unwrap();
    fs::write(
        &state.spec.path,
        source.replace("ecs.g8i.xlarge", "ecs.g8i.2xlarge"),
    )
    .unwrap();
    PeeringsFile::empty()
        .write_to_path(&state_dir.join("peerings.yaml"))
        .unwrap();
    render_service_config_from_state(&state_dir, &state, Vec::new()).unwrap();
    let rendered =
        fs::read_to_string(state_dir.join("services/openclaw/shelter-runtime.yaml")).unwrap();
    assert!(rendered.contains("deploy:"));
    assert!(!rendered.contains("control_8006_peer_203_0_113_10_32"));
    assert!(!rendered.contains("connect_18789_peer_203_0_113_10_32"));
    assert!(rendered.contains("ecs.g8i.xlarge"));
    assert!(!rendered.contains("ecs.g8i.2xlarge"));
    fs::remove_file(&state.spec.path).unwrap();
    render_service_config_from_state(&state_dir, &state, Vec::new()).unwrap();
}

#[test]
fn guest_setup_installs_staged_attestation_challenge_client() {
    let script = guest_setup_script();
    assert!(script.contains("attestation-challenge-client"));
    assert!(script.contains("/opt/confidential-agent/hack/attestation-challenge-client"));
    assert!(!script.contains("attestation-challenge-client package requires yum or dnf"));
    assert!(script.contains("/usr/bin/attestation-challenge-client"));
}

#[cfg(feature = "full")]
#[test]
fn deploy_uses_requested_variant_from_multi_variant_manifest() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
    debug:
      enabled: true
deploy:
  provider: aliyun
  image_variant: debug
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let service_dir = temp.path().join("state/services/openclaw");
    let shelter_dir = service_dir.join("shelter");
    let release_id = "openclaw-agent-release-20260511130000";
    let debug_id = "openclaw-agent-debug-20260511130000";
    let release_image = shelter_dir
        .join("images")
        .join(release_id)
        .join("image.qcow2");
    let debug_image = shelter_dir
        .join("images")
        .join(debug_id)
        .join("image.qcow2");
    fs::create_dir_all(release_image.parent().unwrap()).unwrap();
    fs::create_dir_all(debug_image.parent().unwrap()).unwrap();
    fs::write(&release_image, "release").unwrap();
    fs::write(&debug_image, "debug").unwrap();
    for (id, image) in [(release_id, &release_image), (debug_id, &debug_image)] {
        let result = shelter_build_result_path(&shelter_dir, id);
        fs::create_dir_all(result.parent().unwrap()).unwrap();
        fs::write(
            result,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": id,
                "image_path": image,
                "artifact": {
                    "manifest_sha256":format!("sha256:{id}"), "manifest_digest":format!("sha256:{}", "a".repeat(64)),
                    "source_sha256":sha256_file(image).unwrap(), "source_size":image.metadata().unwrap().len(),
                },
                "reference_value": {"measurement.uki.SHA-384": ["a".repeat(96)]},
                "rekor_value": null
            }))
            .unwrap(),
        )
        .unwrap();
    }
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.build_id = release_id.to_string();
    state.build.variant = "release".to_string();
    state.build.image_path = release_image.clone();
    write_state(&temp.path().join("state"), &state);
    fs::create_dir_all(&service_dir).unwrap();
    fs::write(
        service_dir.join("manifest.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "service_id": "openclaw",
            "shelter_build_id": release_id,
            "shelter_work_dir": shelter_dir,
            "build_result": shelter_build_result_path(&shelter_dir, release_id),
            "deploy_result": shelter_deploy_result_path(&service_dir.join("terraform/unused")),
            "shelter_config": service_dir.join("shelter.yaml"),
            "agentd_bin": "/bin/confidential-agentd",
            "agentd_service": "/etc/systemd/system/confidential-agentd.service",
            "gateway_bin": "/bin/cai-gateway",
            "gateway_service": "/etc/systemd/system/cai-gateway.service",
            "tng_service": "/etc/systemd/system/trusted-network-gateway.service",
            "fde_config_file": "/build/fde.toml",
            "policy_default": "/build/default.rego",
            "policy_local_dev": "/build/local-dev.rego",
            "images_dir": service_dir.join("artifacts"),
            "cache_dir": service_dir.join("cache"),
            "variants": {
                "release": {
                    "shelter_build_id": release_id,
                    "build_result": shelter_build_result_path(&shelter_dir, release_id),
                    "extra_files": []
                },
                "debug": {
                    "shelter_build_id": debug_id,
                    "build_result": shelter_build_result_path(&shelter_dir, debug_id),
                    "extra_files": []
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let shelter = temp.path().join("fake-shelter");
    let log = temp.path().join("shelter.log");
    write_fake_shelter(&shelter, &log);
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    cli.shelter_bin = shelter;

    cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec,
            skip_inject: true,
            render_only: false,
            skip_peering_check: true,
        },
    )
    .unwrap();
    std::env::set_var("PATH", old_path);

    let invocations = fs::read_to_string(log).unwrap();
    assert!(invocations.contains(&format!("\"run\", \"{debug_id}\"")));
    assert!(!invocations.contains(&format!("\"run\", \"{release_id}\"")));
    let deployed = read_service_state_file(&service_dir.join("state.json"))
        .unwrap()
        .unwrap();
    assert!(invocations.contains(&format!(r#""--manifest-sha256", "sha256:{debug_id}""#)));
    assert_eq!(deployed.build.build_id, debug_id);
    assert_eq!(deployed.build.variant, "debug");
    assert_eq!(deployed.build.image_path, debug_image);
    let terraform_dir = shelter_dir.join("deploy").join("a".repeat(64));
    assert_eq!(deployed.deploy.terraform_dir.as_ref(), Some(&terraform_dir));
    let manifest = read_build_manifest(&service_dir.join("manifest.json")).unwrap();
    assert_eq!(
        manifest.deploy_result,
        shelter_deploy_result_path(&terraform_dir)
    );
}

#[test]
fn latest_built_image_reads_shelter_build_result_json() {
    let temp = tempfile::tempdir().unwrap();
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    let build_id = shelter_build_id(&spec);
    let result_path = shelter_build_result_path(&paths.shelter_work_dir, &build_id);
    fs::create_dir_all(result_path.parent().unwrap()).unwrap();
    fs::write(
            &result_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": build_id,
                "image_path": "/state/shelter/images/openclaw-agent-release/image-openclaw-agent-release.qcow2",
                "reference_value": {"measurement.uki.SHA-384": ["a".repeat(96)]},
                "rekor_value": null
            }))
            .unwrap(),
        )
        .unwrap();

    let image = latest_built_image(temp.path(), &spec).unwrap();

    assert_eq!(
        image,
        PathBuf::from(
            "/state/shelter/images/openclaw-agent-release/image-openclaw-agent-release.qcow2"
        )
    );
}

#[test]
fn render_bootstrap_carries_app_service_for_daemon_readiness() {
    let temp = tempfile::tempdir().unwrap();
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
  app_service: cai-openclaw-gateway.service
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let paths = context_paths(temp.path(), "openclaw");

    let bootstrap = render_bootstrap(&paths, &spec).unwrap();

    assert_eq!(
        bootstrap.app_service.as_deref(),
        Some("cai-openclaw-gateway.service")
    );
}

#[test]
fn write_bootstrap_file_protects_embedded_gateway_private_key() {
    let temp = tempfile::tempdir().unwrap();
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    let bootstrap = render_bootstrap(&paths, &spec).unwrap();
    fs::write(&paths.bootstrap_file, "{}\n").unwrap();
    fs::set_permissions(&paths.bootstrap_file, fs::Permissions::from_mode(0o644)).unwrap();

    write_bootstrap_file(&paths.bootstrap_file, &bootstrap).unwrap();

    let persisted: BootstrapConfig =
        serde_json::from_str(&fs::read_to_string(&paths.bootstrap_file).unwrap()).unwrap();
    let identity = bootstrap
        .gateway_identity
        .as_ref()
        .expect("bootstrap should embed gateway identity");
    assert!(!identity.private_key.is_empty());
    assert_eq!(
        persisted.gateway_identity.as_ref().unwrap().private_key,
        identity.private_key
    );
    assert_eq!(
        fs::metadata(&paths.bootstrap_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(paths.service_dir.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&paths.service_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&paths.secrets_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn write_bootstrap_file_rejects_symlink_target() {
    let temp = tempfile::tempdir().unwrap();
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    let bootstrap = render_bootstrap(&paths, &spec).unwrap();
    let target = temp.path().join("target.json");
    fs::write(&target, "sentinel\n").unwrap();
    std::os::unix::fs::symlink(&target, &paths.bootstrap_file).unwrap();

    let err = write_bootstrap_file(&paths.bootstrap_file, &bootstrap).unwrap_err();

    assert!(format!("{err:#}").contains("symlink"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "sentinel\n");
}

#[test]
fn render_agent_card_uses_rekor_metadata_and_rejects_disabled_a2a() {
    let yaml = r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789, 18800]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: rekor
  rekor:
    cosign_key: ./cosign.key
resources: {}
a2a:
  id: openclaw-agent
  name: OpenClaw
  cacheTtlSec: 120
  skills:
    - id: chat
      name: Chat
"#;
    let spec = AgentSpec::from_yaml(yaml, Path::new("/project")).unwrap();
    let meta = serde_json::json!({
        "rekor_url": "https://rekor.sigstore.dev",
        "artifact_id": "openclaw-release",
        "artifact_type": "uki",
        "artifact_version": "20260514",
        "rv_name": "measurement.uki.SHA-384"
    });

    let sample = serde_json::json!({"measurement.uki.SHA-384": ["abc123"]});
    let card = render_agent_card(&spec, "198.51.100.20", &meta, Some(&sample)).unwrap();

    assert_eq!(card.name, "OpenClaw");
    assert_eq!(card.protocol_version, "1.0");
    assert_eq!(
        card.supported_interfaces[0].url,
        "http://198.51.100.20:18789/a2a"
    );
    let ext = confidential_extension(&card).unwrap();
    assert_eq!(ext.id, "openclaw-agent");
    assert_eq!(ext.cache_ttl_sec, 120);
    assert_eq!(
        ext.ports.iter().map(|port| port.port).collect::<Vec<_>>(),
        vec![18789]
    );
    assert_eq!(ext.rekor.artifact_id, "openclaw-release");
    assert_eq!(ext.reference_values.as_ref(), Some(&sample));

    let disabled = AgentSpec::from_yaml(
        &yaml.replace("a2a:\n", "a2a:\n  enabled: false\n"),
        Path::new("/project"),
    )
    .unwrap();
    let err = render_agent_card(&disabled, "198.51.100.20", &meta, Some(&sample)).unwrap_err();
    assert!(err.to_string().contains("a2a is disabled"));

    let no_connect = AgentSpec::from_yaml(
        &yaml.replace("  connect: [18789]\n", "  connect: []\n"),
        Path::new("/project"),
    )
    .unwrap();
    let err = render_agent_card(&no_connect, "198.51.100.20", &meta, Some(&sample)).unwrap_err();
    assert!(err.to_string().contains("a2a requires service.connect"));
}

#[test]
fn latest_built_image_uses_current_state_build_id() {
    let temp = tempfile::tempdir().unwrap();
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let build_id = "openclaw-agent-release-20260508123045123";
    let paths = context_paths(temp.path(), "openclaw");
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.build_id = build_id.to_string();
    state.build.image_path =
        PathBuf::from("/state/shelter/images/openclaw-agent-release-20260508123045123/image.qcow2");
    write_state(temp.path(), &state);
    let result_path = shelter_build_result_path(&paths.shelter_work_dir, build_id);
    fs::create_dir_all(result_path.parent().unwrap()).unwrap();
    fs::write(
        &result_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": build_id,
            "image_path": state.build.image_path,
            "reference_value": {"measurement.uki.SHA-384": ["a".repeat(96)]},
            "rekor_value": null
        }))
        .unwrap(),
    )
    .unwrap();

    let image = latest_built_image(temp.path(), &spec).unwrap();

    assert_eq!(
        image,
        PathBuf::from("/state/shelter/images/openclaw-agent-release-20260508123045123/image.qcow2")
    );
}

#[test]
fn materialize_build_artifacts_reads_manifest_result_path() {
    let temp = tempfile::tempdir().unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    let result_path = temp.path().join("custom-build-result.json");
    fs::write(
        &result_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": "openclaw-agent-release",
            "image_path": "/shelter/images/openclaw-agent-release/image.qcow2",
            "reference_value": {"measurement.uki.SHA-384": ["a".repeat(96)]},
            "rekor_value": null
        }))
        .unwrap(),
    )
    .unwrap();

    let artifacts =
        materialize_shelter_build_artifacts(&paths, &result_path, "openclaw-agent-release")
            .unwrap();

    assert_eq!(
        artifacts.image_path,
        PathBuf::from("/shelter/images/openclaw-agent-release/image.qcow2")
    );
    assert_eq!(
        artifacts.sample_rv.unwrap(),
        paths.service_dir.join("shelter-reference-values.json")
    );
}

#[test]
fn bind_shelter_deployment_rejects_mismatched_or_unsafe_status() {
    let temp = tempfile::tempdir().unwrap();
    let id = "a".repeat(64);
    let terraform_dir = temp.path().join("deploy").join(&id);
    fs::create_dir_all(&terraform_dir).unwrap();
    let result_path = shelter_deploy_result_path(&terraform_dir);
    let valid_status = serde_json::json!({
        "schema": "io.shelter.instance-status",
        "id": id,
        "name": "openclaw",
        "location": "remote"
    });
    let valid_result = serde_json::json!({
        "deployment_id": id,
        "deploy": {"name": "openclaw"}
    });
    let shelter = temp.path().join("fake-shelter");
    let mut cli = test_cli();
    cli.shelter_bin = shelter.clone();
    for (status_key, status_value, result_key, result_value) in [
        ("name", "other", "deployment_id", id.as_str()),
        ("location", "local", "deployment_id", id.as_str()),
        ("schema_version", "unknown", "deployment_id", id.as_str()),
        ("id", "../other", "deployment_id", id.as_str()),
        ("id", id.as_str(), "deployment_id", "wrong-id"),
    ] {
        let mut status = valid_status.clone();
        status[status_key] = status_value.into();
        let mut result = valid_result.clone();
        result[result_key] = result_value.into();
        fs::write(&result_path, serde_json::to_vec(&result).unwrap()).unwrap();
        write_script(
            &shelter,
            &format!("#!/bin/sh\ncat <<'JSON'\n{status}\nJSON\n"),
        );
        let mut prepared = PreparedConfig {
            image: None,
            rendered_config: temp.path().join("shelter.yaml"),
            shelter_build_id: "openclaw".into(),
            shelter_work_dir: temp.path().to_path_buf(),
            build_result: temp.path().join("build-result.json"),
            deploy_result: temp.path().join("unresolved-result.json"),
            deploy_names: None,
            terraform_dir: None,
            debug_ssh: None,
            cloud_image_id: None,
        };
        assert!(bind_shelter_deployment(&cli, &mut prepared).is_err());
        assert_eq!(prepared.terraform_dir, None);
        assert_eq!(
            prepared.deploy_result,
            temp.path().join("unresolved-result.json")
        );
    }
}

#[test]
fn resolve_deploy_observation_reads_shelter_deploy_result_json() {
    let temp = tempfile::tempdir().unwrap();
    let deploy_result = temp.path().join("deploy-result.json");
    fs::write(
        &deploy_result,
        serde_json::to_string_pretty(&serde_json::json!({
            "deployment_id": "a".repeat(64),
            "image_path": "/image.qcow2",
            "reference_value": null,
            "rekor_value": null,
            "deploy": {
                "name": "openclaw-agent-release",
                "provider_instance_id": {"value": "i-test"},
                "public_ip": {"value": "39.0.0.1"},
                "private_ip": {"value": "10.0.0.8"},
                "components": null,
                "outputs": {
                    "security_group_id": {"value": "sg-test"}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let mut prepared = PreparedConfig {
        image: None,
        rendered_config: PathBuf::from("/state/shelter.yaml"),
        shelter_build_id: "openclaw-agent-release".to_string(),
        shelter_work_dir: temp.path().join("shelter"),
        build_result: temp
            .path()
            .join("shelter/images/openclaw-agent-release/build-result.json"),
        deploy_result,
        deploy_names: None,
        terraform_dir: None,
        debug_ssh: None,
        cloud_image_id: None,
    };
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();

    let observation = resolve_deploy_observation(&prepared, &spec).unwrap();

    assert_eq!(observation.instance_id.as_deref(), Some("i-test"));
    assert_eq!(observation.security_group_id.as_deref(), Some("sg-test"));
    assert_eq!(observation.public_ip.as_deref(), Some("39.0.0.1"));
    assert_eq!(observation.private_ip.as_deref(), Some("10.0.0.8"));

    // A published-image alias is bound by status; provider resource names can
    // differ. Accept only the result carrying that exact bound deployment ID.
    let id = "a".repeat(64);
    prepared.image = Some(images::ImageDeployment {
        source: confidential_agent_core::spec::PublishedImageSpec {
            release_digest: format!("sha256:{}", "1".repeat(64)),
            release: temp.path().join("release.json"),
            manifest: Some(format!("sha256:{}", "0".repeat(64))),
            legacy_account_id: None,
            image_id: None,
        },
        image_id: "m-shared".into(),
    });
    prepared.terraform_dir = Some(temp.path().join("deploy").join(&id));
    let mut result: serde_json::Value =
        serde_json::from_slice(&fs::read(&prepared.deploy_result).unwrap()).unwrap();
    result["deploy"]["name"] = format!("shelter-{id}").into();
    fs::write(
        &prepared.deploy_result,
        serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
    assert_eq!(
        resolve_deploy_observation(&prepared, &spec)
            .unwrap()
            .instance_id,
        observation.instance_id
    );
    result["deployment_id"] = "b".repeat(64).into();
    fs::write(
        &prepared.deploy_result,
        serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
    assert!(resolve_deploy_observation(&prepared, &spec).is_err());
    prepared.terraform_dir = None;
    assert!(resolve_deploy_observation(&prepared, &spec).is_err());
}

#[test]
fn resolve_deploy_observation_reads_multi_instance_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let deploy_result = temp.path().join("deploy-result.json");
    fs::write(
        &deploy_result,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": "vllm-inference-agent-release",
            "image_path": "/image.qcow2",
            "reference_value": null,
            "rekor_value": null,
            "deploy": {
                "name": "vllm-20260429103011",
                "instance_id": null,
                "public_ip": null,
                "private_ip": null,
                "components": null,
                "outputs": {
                    "instance_ids": {"value": ["i-aaa", "i-bbb", "i-ccc"]},
                    "instance_private_ips": {"value": ["10.0.1.1", "10.0.1.2", "10.0.1.3"]},
                    "slb_vip": {"value": "10.0.1.100"}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let prepared = PreparedConfig {
        rendered_config: PathBuf::from("/state/shelter.yaml"),
        shelter_build_id: "vllm-inference-agent-release".to_string(),
        shelter_work_dir: temp.path().join("shelter"),
        build_result: temp
            .path()
            .join("shelter/images/vllm-inference-agent-release/build-result.json"),
        deploy_result,
        deploy_names: None,
        terraform_dir: None,
        debug_ssh: None,
        cloud_image_id: None,
        image: None,
    };
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: vllm-inference
  ports: [8080]
  connect: [8080]
build:
  image_name: vllm-inference-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.gn8v-tee.4xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
  replicas: 3
  slb:
    enabled: true
    slb_type: nlb
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();

    let observation = resolve_deploy_observation(&prepared, &spec).unwrap();

    assert_eq!(observation.instance_ids, vec!["i-aaa", "i-bbb", "i-ccc"]);
    assert_eq!(
        observation.instance_private_ips,
        vec!["10.0.1.1", "10.0.1.2", "10.0.1.3"]
    );
    assert_eq!(observation.slb_vip.as_deref(), Some("10.0.1.100"));
    assert!(observation.instance_id.is_none());
    assert!(observation.public_ip.is_none());
}

#[test]
fn deploy_result_string_list_handles_bare_and_wrapped_arrays() {
    // Bare array
    let bare = serde_json::json!(["10.0.1.1", "10.0.1.2"]);
    assert_eq!(
        deploy_result_string_list(Some(&bare)),
        vec!["10.0.1.1".to_string(), "10.0.1.2".to_string()]
    );

    // Wrapped object with `value` key
    let wrapped = serde_json::json!({"value": ["10.0.1.1", "10.0.1.2"]});
    assert_eq!(
        deploy_result_string_list(Some(&wrapped)),
        vec!["10.0.1.1".to_string(), "10.0.1.2".to_string()]
    );

    // Empty / null / missing
    assert!(deploy_result_string_list(Some(&serde_json::Value::Null)).is_empty());
    assert!(deploy_result_string_list(None).is_empty());
    assert!(deploy_result_string_list(Some(&serde_json::json!("single"))).is_empty());

    // Filters empty strings
    let with_empty = serde_json::json!(["10.0.1.1", "", "  "]);
    assert_eq!(
        deploy_result_string_list(Some(&with_empty)),
        vec!["10.0.1.1".to_string()]
    );
}

#[test]
fn service_state_preserves_generated_image_import_name_without_explicit_image_source() {
    let temp = tempfile::tempdir().unwrap();
    let spec_path = temp.path().join("openclaw.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    debug:
      enabled: true
deploy:
  provider: aliyun
  image_variant: debug
  instance_type: ecs.gn8v-tee.4xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let spec = AgentSpec::from_path(&spec_path).unwrap();
    let names = DeployNames::from_run_id(&spec, "20260506130056");
    let paths = context_paths(temp.path(), "openclaw");
    let build_id = shelter_build_id(&spec);
    let build_result = shelter_build_result_path(&paths.shelter_work_dir, &build_id);
    fs::create_dir_all(build_result.parent().unwrap()).unwrap();
    fs::write(
            &build_result,
            serde_json::to_string_pretty(&serde_json::json!({
                "id": build_id,
                "image_path": "/state/shelter/images/openclaw-agent-debug/image-openclaw-agent-debug.qcow2",
                "reference_value": null,
                "rekor_value": null
            }))
            .unwrap(),
        )
        .unwrap();
    let prepared = PreparedConfig {
        image: None,
        rendered_config: paths.rendered_config.clone(),
        shelter_build_id: build_id,
        shelter_work_dir: paths.shelter_work_dir.clone(),
        build_result,
        deploy_result: shelter_deploy_result_path(&paths.service_dir.join("terraform/active")),
        deploy_names: Some(names.clone()),
        terraform_dir: Some(paths.service_dir.join("terraform/active")),
        debug_ssh: None,
        cloud_image_id: None,
    };

    let state = build_service_state(
        temp.path(),
        &spec_path,
        &spec,
        &DeployObservation::default(),
        &prepared,
        "deployed",
    )
    .unwrap();

    assert_eq!(
        state.deploy.image_import_name.as_deref(),
        Some(names.image_import_name.as_str())
    );
}

#[test]
fn service_state_records_published_image_id_from_prepared_config() {
    let temp = tempfile::tempdir().unwrap();
    let spec_path = temp.path().join("openclaw.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let spec = AgentSpec::from_path(&spec_path).unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    let build_id = shelter_build_id(&spec);
    let build_result = shelter_build_result_path(&paths.shelter_work_dir, &build_id);
    let image_path = temp.path().join("image.qcow2");
    write_build_result(&build_result, &build_id, &image_path);
    fs::write(&image_path, "image").unwrap();
    let prepared = PreparedConfig {
        image: None,
        rendered_config: paths.rendered_config.clone(),
        shelter_build_id: build_id,
        shelter_work_dir: paths.shelter_work_dir.clone(),
        build_result,
        deploy_result: shelter_deploy_result_path(&paths.service_dir.join("terraform/active")),
        deploy_names: Some(DeployNames::new(&spec)),
        terraform_dir: Some(paths.service_dir.join("terraform/active")),
        debug_ssh: None,
        cloud_image_id: Some("m-2ze123abc".to_string()),
    };

    let state = build_service_state(
        temp.path(),
        &spec_path,
        &spec,
        &DeployObservation::default(),
        &prepared,
        "deployed",
    )
    .unwrap();

    assert_eq!(
        state.deploy.published_image_id.as_deref(),
        Some("m-2ze123abc")
    );
}

#[test]
fn render_service_config_from_state_preserves_published_image_id() {
    let temp = tempfile::tempdir().unwrap();
    let spec_path = temp.path().join("openclaw.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "active".to_string();
    state.spec.sha256 = sha256_file(&spec_path).unwrap();
    state.spec.path = spec_path;
    state.deploy.published_image_id = Some("m-2ze123abc".to_string());
    write_state(temp.path(), &state);
    write_manifest(temp.path(), "openclaw", &state.build.build_id);

    render_service_config_from_state(temp.path(), &state, Vec::new()).unwrap();

    let rendered = fs::read_to_string(shelter_runtime_config_path(
        &context_paths(temp.path(), "openclaw").rendered_config,
    ))
    .unwrap();
    let deploy_section = rendered.split("deploy:").nth(1).unwrap();
    assert!(deploy_section.contains("image_id: m-2ze123abc"));
    assert!(!deploy_section.contains("image:\n"));
}

#[test]
fn debug_deploy_without_configured_key_generates_stable_key_paths() {
    let temp = tempfile::tempdir().unwrap();
    let spec_yaml = r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release:
      enabled: true
    debug:
      enabled: true
deploy:
  provider: aliyun
  image_variant: debug
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#;
    let mut spec = AgentSpec::from_yaml(spec_yaml, temp.path()).unwrap();
    let paths = context_paths(temp.path(), "openclaw");

    let generated = ensure_debug_ssh_key_with_generator(&paths, &mut spec, |private, public| {
        fs::write(private, "PRIVATE").unwrap();
        fs::write(public, "PUBLIC").unwrap();
        Ok(())
    })
    .unwrap()
    .unwrap();

    assert_eq!(generated.private_key, paths.secrets_dir.join("debug_ssh"));
    assert_eq!(
        generated.public_key,
        paths.secrets_dir.join("debug_ssh.pub")
    );
    assert_eq!(
        spec.build
            .variants
            .debug
            .as_ref()
            .and_then(|debug| debug.ssh_public_key.as_ref()),
        Some(&generated.public_key)
    );

    let mut fresh_spec = AgentSpec::from_yaml(spec_yaml, temp.path()).unwrap();
    let reused = ensure_debug_ssh_key_with_generator(&paths, &mut fresh_spec, |_, _| {
        panic!("existing generated debug SSH key should be reused")
    })
    .unwrap();
    assert_eq!(reused, Some(generated.clone()));

    let reused = ensure_debug_ssh_key_with_generator(&paths, &mut spec, |_, _| {
        panic!("configured debug SSH key should not be replaced")
    })
    .unwrap();
    assert_eq!(reused, None);
}

#[test]
fn configured_debug_key_is_only_staged_for_the_debug_build_variant() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        temp.path().join("debug.pub"),
        "ssh-ed25519 AAAA configured\n",
    )
    .unwrap();
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ssh: true
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  variants:
    release: {enabled: true}
    debug:
      enabled: true
      ssh_public_key: ./debug.pub
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    let result = cmd_build(
        &cli,
        &BuildArgs {
            spec,
            render_only: true,
        },
    );
    std::env::set_var("PATH", old_path);
    result.unwrap();

    let attempt = fs::read_dir(cli.state_dir.join("services/openclaw/build-attempts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for variant in ["release", "debug"] {
        let directory = attempt.join(variant);
        let manifest = read_build_manifest(&directory.join("manifest.json")).unwrap();
        let rendered = fs::read_to_string(directory.join("shelter.yaml")).unwrap();
        assert!(rendered.contains("openssh-server"));
        for (destination, staged) in [
            ("/root/.ssh/authorized_keys", "debug_authorized_keys"),
            (
                "/etc/confidential-agent/debug-ssh-enabled",
                "debug-ssh-enabled",
            ),
        ] {
            assert_eq!(
                manifest
                    .extra_files
                    .iter()
                    .any(|asset| asset.destination == destination),
                variant == "debug",
                "{variant}: {destination}"
            );
            assert_eq!(rendered.contains(destination), variant == "debug");
            assert_eq!(
                directory.join("guest").join(staged).exists(),
                variant == "debug"
            );
        }
    }
}

#[test]
fn debug_deploy_stages_authorized_keys() {
    let temp = tempfile::tempdir().unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    fs::create_dir_all(&paths.secrets_dir).unwrap();
    fs::create_dir_all(&paths.guest_staging_dir).unwrap();
    let public_key = paths.secrets_dir.join("debug_ssh.pub");
    fs::write(&public_key, "ssh-ed25519 AAAA test\n").unwrap();
    let debug_ssh = LocalDebugSshKey {
        private_key: paths.secrets_dir.join("debug_ssh"),
        public_key,
    };
    let mut assets = GuestAssets {
        agentd_bin: paths.guest_staging_dir.join("confidential-agentd"),
        agentd_service: paths.guest_staging_dir.join("confidential-agentd.service"),
        gateway_bin: paths.guest_staging_dir.join("cai-gateway"),
        gateway_service: paths.guest_staging_dir.join("cai-gateway.service"),
        tng_service: paths
            .guest_staging_dir
            .join("trusted-network-gateway.service"),
        fde_config_file: paths.guest_staging_dir.join("fde.toml"),
        policy_default: paths.guest_staging_dir.join("default.rego"),
        policy_local_dev: paths.guest_staging_dir.join("local-dev.rego"),
        guest_setup_script: None,
        extra_files: Vec::new(),
    };

    stage_debug_ssh_authorized_keys(&mut assets, &paths, Some(&debug_ssh.public_key)).unwrap();

    assert_eq!(assets.extra_files.len(), 2);
    assert_eq!(
        assets.extra_files[0].destination,
        "/root/.ssh/authorized_keys"
    );
    assert_eq!(
        assets.extra_files[1].destination,
        "/etc/confidential-agent/debug-ssh-enabled"
    );
    assert_eq!(
        fs::read_to_string(&assets.extra_files[0].source).unwrap(),
        "ssh-ed25519 AAAA test\n"
    );
    assert_eq!(
        fs::read_to_string(&assets.extra_files[1].source).unwrap(),
        "1\n"
    );
}

#[test]
fn debug_deploy_stages_configured_authorized_keys() {
    let temp = tempfile::tempdir().unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    fs::create_dir_all(&paths.guest_staging_dir).unwrap();
    let public_key = temp.path().join("configured_debug_ssh.pub");
    fs::write(&public_key, "ssh-ed25519 BBBB configured\n").unwrap();
    let mut assets = GuestAssets {
        agentd_bin: paths.guest_staging_dir.join("confidential-agentd"),
        agentd_service: paths.guest_staging_dir.join("confidential-agentd.service"),
        gateway_bin: paths.guest_staging_dir.join("cai-gateway"),
        gateway_service: paths.guest_staging_dir.join("cai-gateway.service"),
        tng_service: paths
            .guest_staging_dir
            .join("trusted-network-gateway.service"),
        fde_config_file: paths.guest_staging_dir.join("fde.toml"),
        policy_default: paths.guest_staging_dir.join("default.rego"),
        policy_local_dev: paths.guest_staging_dir.join("local-dev.rego"),
        guest_setup_script: None,
        extra_files: Vec::new(),
    };

    stage_debug_ssh_authorized_keys(&mut assets, &paths, Some(&public_key)).unwrap();

    assert_eq!(assets.extra_files.len(), 2);
    assert_eq!(
        fs::read_to_string(&assets.extra_files[0].source).unwrap(),
        "ssh-ed25519 BBBB configured\n"
    );
    assert_eq!(
        assets.extra_files[1].destination,
        "/etc/confidential-agent/debug-ssh-enabled"
    );
}

#[test]
fn debug_ssh_key_generator_writes_openssh_ed25519_pair() {
    let temp = tempfile::tempdir().unwrap();
    let private_key = temp.path().join("debug_ssh");
    let public_key = temp.path().join("debug_ssh.pub");

    generate_debug_ssh_key("openclaw", &private_key, &public_key).unwrap();

    let private = fs::read_to_string(private_key).unwrap();
    let public = fs::read_to_string(public_key).unwrap();
    assert!(private.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----\n"));
    assert!(private.ends_with("-----END OPENSSH PRIVATE KEY-----\n"));
    let parts = public.split_whitespace().collect::<Vec<_>>();
    assert_eq!(parts[0], "ssh-ed25519");
    assert_eq!(parts[2], "confidential-agent:openclaw:debug");
    let public_blob = BASE64_STANDARD.decode(parts[1]).unwrap();
    assert_eq!(&public_blob[0..4], &11u32.to_be_bytes());
    assert_eq!(&public_blob[4..15], b"ssh-ed25519");
    assert_eq!(&public_blob[15..19], &32u32.to_be_bytes());
    assert_eq!(public_blob.len(), 51);
}

#[test]
fn debug_ssh_key_generator_output_is_accepted_by_ssh_keygen_when_available() {
    if Command::new("ssh-keygen").arg("-?").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let private_key = temp.path().join("debug_ssh");
    let public_key = temp.path().join("debug_ssh.pub");
    generate_debug_ssh_key("openclaw", &private_key, &public_key).unwrap();
    set_mode(&private_key, 0o600).unwrap();

    let output = Command::new("ssh-keygen")
        .arg("-y")
        .arg("-f")
        .arg(&private_key)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let derived = String::from_utf8(output.stdout).unwrap();
    let expected = fs::read_to_string(public_key).unwrap();
    let derived_parts = derived.split_whitespace().take(2).collect::<Vec<_>>();
    let expected_parts = expected.split_whitespace().take(2).collect::<Vec<_>>();
    assert_eq!(derived_parts, expected_parts);
}

#[test]
fn debug_ssh_hint_uses_generated_private_key_and_public_ip() {
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.build.variant = "debug".to_string();
    state.build.debug_ssh = Some(confidential_agent_core::schema::LocalDebugSshKey {
        private_key: PathBuf::from("/state/services/openclaw/secrets/debug_ssh"),
        public_key: PathBuf::from("/state/services/openclaw/secrets/debug_ssh.pub"),
    });

    let hint = debug_ssh_hint(&state).unwrap();

    assert_eq!(
        hint,
        "openclaw: ssh -i /state/services/openclaw/secrets/debug_ssh root@39.0.0.1"
    );
    state.deploy.public_ip = Some("replicas.example.invalid".into());
    state.deploy.instance_public_ips = vec!["39.0.0.1".into(), "39.0.0.2".into()];
    assert_eq!(debug_ssh_hint(&state).unwrap(), hint);
    let view = status_views(Path::new("/state"), &[state]).remove(0);
    assert_eq!(view.cloud.management_ip.as_deref(), Some("39.0.0.1"));
}

#[test]
fn debug_ssh_command_errors_when_state_missing() {
    let temp = tempfile::tempdir().unwrap();
    let err = resolve_debug_ssh_command(temp.path(), "openclaw", None, &[]).unwrap_err();

    assert!(err
        .to_string()
        .contains("service 'openclaw' has no local state"));
}

#[test]
fn debug_ssh_command_errors_without_debug_key() {
    let temp = tempfile::tempdir().unwrap();
    let state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    write_state(temp.path(), &state);

    let err = resolve_debug_ssh_command(temp.path(), "openclaw", None, &[]).unwrap_err();

    assert!(err.to_string().contains("has no debug SSH key"));
}

#[test]
fn published_debug_ssh_uses_an_explicit_key_without_changing_deployment_state() {
    let root = tempfile::tempdir().unwrap();
    let key = root.path().join("operator-debug-key");
    fs::write(&key, "test private key").unwrap();
    let mut state = debug_ssh_state("shared-debug");
    state.build.debug_ssh = None;
    state.build.remote = true;
    state.deploy.public_ip = Some("lb.example.invalid".into());
    state.deploy.instance_public_ips = vec!["192.0.2.1".into(), "192.0.2.2".into()];
    write_state(root.path(), &state);
    let path = context_paths(root.path(), &state.service_id).service_state;
    let original = fs::read(&path).unwrap();
    let arguments = vec![OsString::from("uptime")];
    let command =
        resolve_debug_ssh_command(root.path(), &state.service_id, Some(&key), &arguments).unwrap();
    assert_eq!(command.private_key, key);
    assert_eq!(command.target, "192.0.2.1");
    assert_eq!(command.argv.last(), Some(&OsString::from("uptime")));
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(
        resolve_debug_ssh_command(root.path(), &state.service_id, None, &[])
            .unwrap_err()
            .to_string()
            .contains("--identity-file")
    );
    assert!(resolve_debug_ssh_command(
        root.path(),
        &state.service_id,
        Some(&root.path().join("missing")),
        &[]
    )
    .unwrap_err()
    .to_string()
    .contains("does not exist"));
    state.build.variant = "release".into();
    write_state(root.path(), &state);
    assert!(
        resolve_debug_ssh_command(root.path(), &state.service_id, Some(&key), &[])
            .unwrap_err()
            .to_string()
            .contains("only supported for debug")
    );
    state.build.variant = "debug".into();
    state.phase = "deleted".into();
    write_state(root.path(), &state);
    assert!(
        resolve_debug_ssh_command(root.path(), &state.service_id, Some(&key), &[])
            .unwrap_err()
            .to_string()
            .contains("deleted")
    );
}

#[test]
fn debug_ssh_command_errors_without_ip() {
    let mut state = debug_ssh_state("openclaw");
    state.deploy.public_ip = None;
    state.deploy.private_ip = None;

    let err = build_debug_ssh_command(&state, &[]).unwrap_err();

    assert!(err.to_string().contains("has no public_ip or private_ip"));
}

#[test]
fn debug_ssh_command_appends_extra_args() {
    let state = debug_ssh_state("openclaw");
    let extras = vec![
        OsString::from("-vv"),
        OsString::from("-L"),
        OsString::from("127.0.0.1:8080:127.0.0.1:8080"),
    ];

    let command = build_debug_ssh_command(&state, &extras).unwrap();

    assert_eq!(
        command.argv,
        vec![
            OsString::from("ssh"),
            OsString::from("-i"),
            OsString::from("/state/services/openclaw/secrets/debug_ssh"),
            OsString::from("root@39.0.0.1"),
            OsString::from("-vv"),
            OsString::from("-L"),
            OsString::from("127.0.0.1:8080:127.0.0.1:8080"),
        ]
    );
}

#[test]
fn debug_ssh_command_prefers_public_ip() {
    let mut state = debug_ssh_state("openclaw");
    state.deploy.public_ip = Some("39.0.0.1".to_string());
    state.deploy.private_ip = Some("10.0.1.20".to_string());

    let command = build_debug_ssh_command(&state, &[]).unwrap();

    assert_eq!(command.target, "39.0.0.1");
    assert_eq!(
        command.argv,
        vec![
            OsString::from("ssh"),
            OsString::from("-i"),
            OsString::from("/state/services/openclaw/secrets/debug_ssh"),
            OsString::from("root@39.0.0.1"),
        ]
    );
}

#[test]
fn debug_ssh_command_falls_back_to_private_ip() {
    let mut state = debug_ssh_state("openclaw");
    state.deploy.public_ip = None;
    state.deploy.private_ip = Some("10.0.1.20".to_string());

    let command = build_debug_ssh_command(&state, &[]).unwrap();

    assert_eq!(command.target, "10.0.1.20");
    assert_eq!(
        command.argv,
        vec![
            OsString::from("ssh"),
            OsString::from("-i"),
            OsString::from("/state/services/openclaw/secrets/debug_ssh"),
            OsString::from("root@10.0.1.20"),
        ]
    );
}

#[test]
fn debug_ssh_command_treats_empty_public_ip_as_absent() {
    let mut state = debug_ssh_state("openclaw");
    state.deploy.public_ip = Some("   ".to_string());
    state.deploy.private_ip = Some("10.0.1.20".to_string());

    let command = build_debug_ssh_command(&state, &[]).unwrap();

    assert_eq!(command.target, "10.0.1.20");
}

fn debug_ssh_state(service_id: &str) -> LocalServiceState {
    let mut state = local_state(
        service_id,
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.build.variant = "debug".to_string();
    state.build.debug_ssh = Some(LocalDebugSshKey {
        private_key: PathBuf::from(format!("/state/services/{service_id}/secrets/debug_ssh")),
        public_key: PathBuf::from(format!(
            "/state/services/{service_id}/secrets/debug_ssh.pub"
        )),
    });
    state
}

#[test]
fn deploy_resource_name_keeps_shelter_default_bucket_valid() {
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: this-service-name-is-intentionally-very-long-to-exercise-oss-bucket-limits
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();

    let names = DeployNames::from_run_id(&spec, "20260429103011");
    let bucket = format!("{}{}", names.resource_name, SHELTER_IMAGE_BUCKET_SUFFIX);

    assert!(bucket.len() <= MAX_SHELTER_IMAGE_BUCKET_LEN);
    assert!(bucket.ends_with("-images"));
    assert!(names.resource_name.ends_with("-20260429103011"));
    assert!(!names.resource_name.ends_with('-'));
}

#[test]
fn destroy_only_recovers_unobserved_attempts_with_a_confirmed_empty_inventory() {
    for case in [
        "empty",
        "retry-empty",
        "planned-private-ip",
        "mismatched-private-ip",
        "unbound-private-ip",
        "retained-resource",
        "invalid-inventory",
        "inventory-error",
        "provider-directory",
        "observed-instance",
        "observed-address",
        "saved-result",
        "confirmed-deployment",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut service = local_state("openclaw", vec![], vec![]);
        service.phase = if case == "retry-empty" {
            "destroying"
        } else if case == "confirmed-deployment" {
            "deployed"
        } else {
            "deploying"
        }
        .into();
        service.deploy.private_ip = None;
        service.deploy.public_ip = None;
        match case {
            "provider-directory" => {
                service.deploy.terraform_dir = Some(temp.path().join("provider"))
            }
            "observed-instance" => service.deploy.instance_id = Some("i-observed".into()),
            "observed-address" => service.deploy.public_ip = Some("192.0.2.1".into()),
            "planned-private-ip" | "mismatched-private-ip" | "unbound-private-ip" => {
                service.deploy.private_ip = Some("10.0.1.20".into())
            }
            _ => {}
        }
        write_state(temp.path(), &service);
        write_manifest(temp.path(), "openclaw", &service.build.build_id);
        let paths = context_paths(temp.path(), "openclaw");
        if matches!(case, "planned-private-ip" | "mismatched-private-ip") {
            let requested = if case == "planned-private-ip" {
                "10.0.1.20"
            } else {
                "10.0.1.21"
            };
            let spec = AgentSpec::from_yaml(
                &format!("schema: confidential-agent/v1\nservice:\n  id: openclaw\n  ports: []\n  connect: []\nbuild:\n  image_name: openclaw-agent\ndeploy:\n  provider: aliyun\n  private_ip: {requested}\n  instance_type: ecs.g8i.xlarge\n  region: cn-beijing\n  zone_id: cn-beijing-l\nattestation:\n  tee: tdx\n  mode: challenge\n  reference_values: sample\nresources: {{}}\n"),
                temp.path(),
            ).unwrap();
            let mut manifest = read_build_manifest(&paths.manifest).unwrap();
            manifest.deployment = Some(DeploymentSnapshot {
                source: service.spec.clone(),
                spec,
                user_data: None,
                deployer_cidr: None,
                inputs: None,
            });
            write_json_atomic(&paths.manifest, &manifest).unwrap();
        }
        if case == "saved-result" {
            let manifest = read_build_manifest(&paths.manifest).unwrap();
            fs::create_dir_all(manifest.deploy_result.parent().unwrap()).unwrap();
            fs::write(manifest.deploy_result, "retained provider result").unwrap();
        }
        let (inventory, inspection_exit) = match case {
            "retained-resource" => (r#"[{"id":"retained","state":"error"}]"#, 0),
            "invalid-inventory" => ("{}", 0),
            "inventory-error" => ("[]", 42),
            _ => ("[]", 0),
        };
        let calls = temp.path().join("shelter-calls");
        let mut cli = test_cli();
        cli.state_dir = temp.path().into();
        cli.shelter_bin = temp.path().join("fake-shelter");
        write_script(
            &cli.shelter_bin,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$4\" >> '{}'\ncase \"$4\" in\nrm) exit 42;;\nps) printf '%s\\n' '{}'; exit {};;\n*) exit 99;;\nesac\n",
                calls.display(), inventory, inspection_exit
            ),
        );
        let result = cmd_destroy(
            &cli,
            &DestroyArgs {
                service: "openclaw".into(),
            },
        );
        let recovered = matches!(case, "empty" | "retry-empty" | "planned-private-ip");
        assert_eq!(result.is_ok(), recovered, "{case}: {result:?}");
        let state = read_service_state_file(&paths.service_state)
            .unwrap()
            .unwrap();
        assert_eq!(
            state.phase,
            if recovered { "deleted" } else { "destroying" }
        );
        let calls = fs::read_to_string(calls).unwrap();
        let inspection_expected = matches!(
            case,
            "empty"
                | "retry-empty"
                | "planned-private-ip"
                | "retained-resource"
                | "invalid-inventory"
                | "inventory-error"
        );
        assert_eq!(calls.contains("ps\n"), inspection_expected, "{case}");
    }
}

#[test]
fn destroy_records_pending_cleanup_when_shelter_destroy_fails() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.deploy.terraform_dir = Some(temp.path().join("services/openclaw/terraform/active"));
    write_state(temp.path(), &service);
    write_manifest(temp.path(), "openclaw", &service.build.build_id);
    let service_dir = temp.path().join("services/openclaw");
    fs::write(
        service_dir.join("shelter.yaml"),
        "deploy:\n  name: openclaw\n",
    )
    .unwrap();
    let shelter = temp.path().join("shelter-fail");
    let argv = temp.path().join("shelter-argv");
    write_script(
        &shelter,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nexit 42\n",
            argv.display()
        ),
    );
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();
    cli.shelter_bin = shelter;

    let err = cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "openclaw".to_string(),
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("shelter exited with status"));
    let recorded = fs::read_to_string(argv).unwrap();
    assert!(recorded.contains("--work-dir\n"));
    assert!(recorded.contains(&format!("rm\n{}\n", service.deploy.resource_name)));
    assert!(!recorded.contains("--terraform-dir\n"));
    assert!(!recorded.contains("services/openclaw/terraform/active\n"));
    let state = read_service_state_file(&service_dir.join("state.json"))
        .unwrap()
        .unwrap();
    assert_eq!(state.phase, "destroying");
}

#[test]
fn destroy_keeps_local_build_artifacts_after_shelter_destroy_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    let service_dir = temp.path().join("services/openclaw");
    service.deploy.terraform_dir = Some(service_dir.join("terraform/active"));
    service.deploy.instance_id = Some("i-test".to_string());
    service.deploy.security_group_id = Some("sg-test".to_string());
    service.build.image_path =
        service_dir.join("shelter/images/openclaw-agent-release/image.qcow2");
    service.build.sample_rv = Some(service_dir.join("shelter-reference-values.json"));
    service.build.rekor_meta = Some(service_dir.join("shelter-rekor-meta.json"));
    service.build.debug_ssh = Some(LocalDebugSshKey {
        private_key: service_dir.join("debug/id_ed25519"),
        public_key: service_dir.join("debug/id_ed25519.pub"),
    });
    write_state(temp.path(), &service);
    write_manifest(temp.path(), "openclaw", &service.build.build_id);
    fs::write(
        service_dir.join("shelter.yaml"),
        "deploy:\n  name: openclaw\n",
    )
    .unwrap();
    fs::create_dir_all(service.build.image_path.parent().unwrap()).unwrap();
    fs::write(&service.build.image_path, "image").unwrap();
    let build_result =
        shelter_build_result_path(&service_dir.join("shelter"), &service.build.build_id);
    fs::create_dir_all(build_result.parent().unwrap()).unwrap();
    fs::write(
        &build_result,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": service.build.build_id,
            "image_path": service.build.image_path,
            "reference_value": {"sample": true},
            "rekor_value": {"rekor": true}
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(service.build.sample_rv.as_ref().unwrap(), "{}").unwrap();
    fs::write(service.build.rekor_meta.as_ref().unwrap(), "{}").unwrap();
    fs::create_dir_all(
        service
            .build
            .debug_ssh
            .as_ref()
            .unwrap()
            .private_key
            .parent()
            .unwrap(),
    )
    .unwrap();
    fs::write(
        &service.build.debug_ssh.as_ref().unwrap().private_key,
        "private",
    )
    .unwrap();
    fs::write(
        &service.build.debug_ssh.as_ref().unwrap().public_key,
        "public",
    )
    .unwrap();
    let shelter = temp.path().join("shelter-ok");
    let argv = temp.path().join("shelter-argv");
    write_script(
        &shelter,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nexit 0\n",
            argv.display()
        ),
    );
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();
    cli.shelter_bin = shelter;

    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "openclaw".to_string(),
        },
    )
    .unwrap();

    assert!(service_dir.exists());
    assert!(service.build.image_path.exists());
    assert!(build_result.exists());
    assert!(service.build.sample_rv.as_ref().unwrap().exists());
    assert!(service.build.rekor_meta.as_ref().unwrap().exists());
    assert!(service
        .build
        .debug_ssh
        .as_ref()
        .unwrap()
        .private_key
        .exists());
    let state = read_service_state_file(&service_dir.join("state.json"))
        .unwrap()
        .unwrap();
    assert_eq!(state.phase, "deleted");
    assert_eq!(state.generation, 2);
    assert_eq!(state.deploy.public_ip, None);
    assert_eq!(state.deploy.private_ip, None);
    assert_eq!(state.deploy.instance_id, None);
    assert_eq!(state.deploy.security_group_id, None);
    assert_eq!(state.deploy.terraform_dir, None);
    assert_eq!(state.deploy.run_id, "");
    assert_eq!(state.deploy.resource_name, "");
    assert_eq!(state.deploy.image_source, None);
    assert_eq!(state.deploy.image_import_name, None);
    assert_eq!(state.deploy.bucket, None);
    assert_eq!(state.deploy.tee, "");
}

#[test]
fn destroy_is_idempotent_for_deleted_service_without_cloud_state() {
    for mode in ["challenge", "trustee"] {
        let temp = tempfile::tempdir().unwrap();
        let mut service = local_state(
            "openclaw",
            vec![18789],
            vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
        );
        service.phase = "deleted".to_string();
        service.attestation_mode = mode.to_string();
        service.deploy.run_id.clear();
        service.deploy.resource_name.clear();
        service.deploy.terraform_dir = None;
        service.deploy.image_source = None;
        service.deploy.image_import_name = None;
        service.deploy.bucket = None;
        service.deploy.instance_id = None;
        service.deploy.security_group_id = None;
        service.deploy.private_ip = None;
        service.deploy.public_ip = None;
        service.deploy.tee.clear();
        write_state(temp.path(), &service);
        let shelter = temp.path().join("shelter-should-not-run");
        write_script(&shelter, "#!/bin/sh\nexit 42\n");
        let mut cli = test_cli();
        cli.state_dir = temp.path().to_path_buf();
        cli.shelter_bin = shelter;

        cmd_destroy(
            &cli,
            &DestroyArgs {
                service: "openclaw".to_string(),
            },
        )
        .unwrap();

        if mode == "trustee" {
            service.deploy.instance_id = Some("i-still-recorded".to_string());
            write_state(temp.path(), &service);
            let error = cmd_destroy(
                &cli,
                &DestroyArgs {
                    service: "openclaw".to_string(),
                },
            )
            .unwrap_err();
            assert!(error.to_string().contains("Trustee state entry is missing"));
            assert_eq!(
                read_service_state_file(&context_paths(temp.path(), "openclaw").service_state)
                    .unwrap()
                    .unwrap()
                    .deploy
                    .instance_id,
                Some("i-still-recorded".to_string())
            );
        }
    }
}

#[test]
fn destroy_before_an_infrastructure_attempt_does_not_invoke_shelter() {
    let temp = tempfile::tempdir().unwrap();
    let shelter = temp.path().join("shelter-should-not-run");
    write_script(&shelter, "#!/bin/sh\nexit 42\n");
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    cli.shelter_bin = shelter;
    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "not-started".into(),
        },
    )
    .unwrap();
    let paths = context_paths(&cli.state_dir, "not-started");
    assert!(!paths.service_state.exists());
    assert!(!paths.manifest.exists());
    let mut built = local_state("not-started", Vec::new(), Vec::new());
    built.phase = "built".into();
    built.deploy = serde_json::from_value(serde_json::json!({
        "provider": "aliyun", "run_id": "planned", "resource_name": "planned",
        "image_import_name": "planned-image", "tee": "tdx"
    }))
    .unwrap();
    write_state(&cli.state_dir, &built);
    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "not-started".into(),
        },
    )
    .unwrap();
    assert_eq!(
        read_service_state_file(&paths.service_state)
            .unwrap()
            .unwrap()
            .phase,
        "built"
    );
    // A recorded attempt with a lost manifest must still fail closed.
    let mut state = local_state("not-started", Vec::new(), Vec::new());
    state.phase = "deploying".into();
    write_state(&cli.state_dir, &state);
    assert!(cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "not-started".into()
        }
    )
    .is_err());
}

#[test]
fn live_status_skips_deleted_services() {
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.phase = "deleted".to_string();
    service.deploy.public_ip = Some("127.0.0.1".to_string());

    let temp = tempfile::tempdir().unwrap();
    let live = collect_live_status(temp.path(), &[service]);

    assert!(live[0].daemon.is_none());
    assert_eq!(
        live[0].live_error.as_deref(),
        Some("service is not active or deployed")
    );
}

#[test]
fn guest_reference_value_source_resolves_mode_specific_files() {
    let temp = tempfile::tempdir().unwrap();
    let paths = context_paths(temp.path(), "svc");
    fs::create_dir_all(&paths.service_dir).unwrap();

    assert!(guest_reference_value_source(&paths, None, "rekor").is_none());
    let rekor = paths.service_dir.join("rekor-rv-list.json");
    fs::write(&rekor, r#"{"rv_list":[]}"#).unwrap();
    assert_eq!(
        guest_reference_value_source(&paths, None, "rekor"),
        Some(rekor)
    );

    let sample = paths.service_dir.join("shelter-reference-values.json");
    assert!(guest_reference_value_source(&paths, Some(&sample), "sample").is_none());
    fs::write(&sample, r#"{"measurement.uki.SHA-384":["abc"]}"#).unwrap();
    assert_eq!(
        guest_reference_value_source(&paths, Some(&sample), "sample"),
        Some(sample)
    );
}

#[test]
fn inject_requires_existing_managed_state() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("confidential-agent.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");

    let err = cmd_inject(
        &cli,
        &InjectArgs {
            spec,
            target_ip: "127.0.0.1".to_string(),
            skip_peering_check: true,
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("run deploy first"));
}

#[cfg(feature = "full")]
#[test]
fn deploy_requires_existing_local_build_before_prepare() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");

    let err = cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec,
            skip_inject: false,
            render_only: false,
            skip_peering_check: true,
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("run build first"));
}

#[cfg(feature = "full")]
#[test]
fn deploy_rejects_missing_current_local_image_before_shelter() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.image_path = temp.path().join("missing.qcow2");
    write_state(temp.path(), &state);
    write_manifest(temp.path(), "openclaw", &state.build.build_id);
    let build_result = shelter_build_result_path(
        &temp.path().join("services/openclaw/shelter"),
        &state.build.build_id,
    );
    fs::create_dir_all(build_result.parent().unwrap()).unwrap();
    fs::write(
        &build_result,
        serde_json::to_string_pretty(&serde_json::json!({
            "id": state.build.build_id,
            "image_path": state.build.image_path,
            "reference_value": null,
            "rekor_value": null
        }))
        .unwrap(),
    )
    .unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    let err = cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec,
            skip_inject: false,
            render_only: false,
            skip_peering_check: true,
        },
    )
    .unwrap_err();

    assert!(err.to_string().contains("local image"));
    assert!(err.to_string().contains("run build first"));
}

#[cfg(feature = "full")]
#[test]
fn deploy_render_only_uses_published_image_without_local_qcow2() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let fake_bin = write_fake_prepare_tools(temp.path());
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var(
        "PATH",
        format!("{}:{}", fake_bin.display(), old_path.to_string_lossy()),
    );
    let spec = temp.path().join("openclaw.yaml");
    fs::write(
        &spec,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.spec.path = spec.clone();
    state.build.image_path = temp.path().join("missing.qcow2");
    let source_sha256 = &hex_encode(&Sha256::digest(b"image"));
    state.build.published.insert(
        "aliyun/cn-beijing/release/build/sha".to_string(),
        test_published_image(&state.build.build_id, source_sha256),
    );
    write_state(temp.path(), &state);
    write_manifest(temp.path(), "openclaw", &state.build.build_id);
    let build_result = shelter_build_result_path(
        &temp.path().join("services/openclaw/shelter"),
        &state.build.build_id,
    );
    write_build_result(
        &build_result,
        &state.build.build_id,
        &state.build.image_path,
    );
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    cli.tools_dir = fake_bin.clone();
    write_script(
        &fake_bin.join("aliyun"),
        "#!/bin/sh\nprintf '%s\\n' '{\"AccountId\":\"123456\"}'\n",
    );
    let credential_names = ["ALICLOUD_ACCESS_KEY", "ALICLOUD_SECRET_KEY"];
    let previous: Vec<_> = credential_names.iter().map(std::env::var_os).collect();
    for name in credential_names {
        std::env::set_var(name, "test");
    }
    let deploy_result = cmd_deploy(
        &cli,
        &DeployArgs {
            image_id: None,
            resume: false,
            spec,
            skip_inject: false,
            render_only: true,
            skip_peering_check: true,
        },
    );
    std::env::set_var("PATH", old_path);
    for (name, old) in credential_names.iter().zip(previous) {
        match old {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    deploy_result.unwrap();

    let rendered = fs::read_to_string(shelter_runtime_config_path(
        &context_paths(temp.path(), "openclaw").rendered_config,
    ))
    .unwrap();
    let deploy_section = rendered.split("deploy:").nth(1).unwrap();
    assert!(deploy_section.contains("image_id: m-2ze123abc"));
    assert!(!deploy_section.contains("image:\n"));
    assert!(!deploy_section.contains("nvme_support:"));
}

#[test]
fn published_image_requires_build_result_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.image_path = temp.path().join("missing.qcow2");
    state.build.published.insert(
        "aliyun/cn-beijing/release/build/sha".to_string(),
        test_published_image(
            &state.build.build_id,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ),
    );
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let variant = BuildManifestVariant {
        preparation_dir: None,
        shelter_build_id: state.build.build_id.clone(),
        build_result: temp.path().join("missing-build-result.json"),
        extra_files: Vec::new(),
        debug_ssh: None,
    };

    let image_id =
        publish::published_image_for_deploy(&test_cli(), &state, &spec, &variant, || {
            Ok("123456".into())
        })
        .unwrap();

    assert!(image_id.is_none());
}

#[test]
fn published_image_for_deploy_skips_stale_entry_and_uses_valid_one() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "built".to_string();
    state.build.image_path = temp.path().join("image.qcow2");
    fs::write(&state.build.image_path, "image").unwrap();
    let source_sha256 = sha256_file(&state.build.image_path).unwrap();
    let build_result = temp.path().join("build-result.json");
    write_build_result(
        &build_result,
        &state.build.build_id,
        &state.build.image_path,
    );
    state.build.published.insert(
        "aliyun/cn-beijing/release/build/000-stale".to_string(),
        test_published_image(
            &state.build.build_id,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ),
    );
    let mut valid = test_published_image(&state.build.build_id, &source_sha256);
    valid.image_id = Some("m-valid".to_string());
    state.build.published.insert(
        "aliyun/cn-beijing/release/build/999-valid".to_string(),
        valid,
    );
    let spec = AgentSpec::from_yaml(
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
        Path::new("/project"),
    )
    .unwrap();
    let variant = BuildManifestVariant {
        preparation_dir: None,
        shelter_build_id: state.build.build_id.clone(),
        build_result,
        extra_files: Vec::new(),
        debug_ssh: None,
    };

    let image_id =
        publish::published_image_for_deploy(&test_cli(), &state, &spec, &variant, || {
            Ok("123456".into())
        })
        .unwrap();

    assert_eq!(image_id.as_deref(), Some("m-valid"));
    let switched =
        publish::published_image_for_deploy(&test_cli(), &state, &spec, &variant, || {
            Ok("other-account".into())
        })
        .unwrap();
    assert!(switched.is_none());
}

#[test]
fn activate_existing_service_state_accepts_deployed_phase() {
    let temp = tempfile::tempdir().unwrap();
    let spec_path = temp.path().join("confidential-agent.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789, 18800]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let spec = AgentSpec::from_path(&spec_path).unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.phase = "deployed".to_string();
    state.deploy.run_id = "20260429110011".to_string();
    state.deploy.resource_name = "openclaw-20260429110011".to_string();

    let activated = activate_existing_service_state(temp.path(), &spec_path, &spec, state).unwrap();

    assert_eq!(activated.phase, "activating");
    assert_eq!(activated.generation, 2);
    assert_eq!(activated.deploy.run_id, "20260429110011");
    assert_eq!(activated.deploy.resource_name, "openclaw-20260429110011");
    assert_eq!(activated.deploy.public_ip.as_deref(), Some("39.0.0.1"));
    assert_eq!(activated.service.ports, vec![18789, 18800]);
    assert!(activated.gateway_identity.is_some());
}

#[test]
fn activate_existing_service_state_generates_missing_gateway_identity() {
    let temp = tempfile::tempdir().unwrap();
    let spec_path = temp.path().join("confidential-agent.yaml");
    fs::write(
        &spec_path,
        r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
attestation:
  tee: tdx
  mode: challenge
  reference_values: sample
resources: {}
"#,
    )
    .unwrap();
    let spec = AgentSpec::from_path(&spec_path).unwrap();
    let mut state = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    state.gateway_identity = None;

    let activated = activate_existing_service_state(temp.path(), &spec_path, &spec, state).unwrap();

    let identity = activated.gateway_identity.expect("gateway identity");
    assert!(!identity.public_key.is_empty());
    assert!(identity.private_key_path.exists());
}

#[test]
fn ensure_gateway_identity_rejects_mismatched_public_key() {
    let temp = tempfile::tempdir().unwrap();
    let paths = context_paths(temp.path(), "openclaw");
    fs::create_dir_all(&paths.secrets_dir).unwrap();
    let private_key = URL_SAFE_NO_PAD.encode([7u8; 32]);
    let wrong_public_key = URL_SAFE_NO_PAD.encode([9u8; 32]);
    fs::write(paths.secrets_dir.join("gateway_identity.seed"), private_key).unwrap();
    fs::write(
        paths.secrets_dir.join("gateway_identity.pub"),
        wrong_public_key,
    )
    .unwrap();

    let err = ensure_gateway_identity(&paths).unwrap_err();

    assert!(err
        .to_string()
        .contains("gateway public key does not match private key seed"));
}

#[test]
fn filtered_mesh_sync_requires_active_local_state() {
    let cli = test_cli();
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state("mcp", vec![3001], Vec::new());
    service.phase = "deployed".to_string();

    let err = sync_mesh_for_services(&cli, temp.path(), vec![service], Some("mcp")).unwrap_err();

    assert!(err
        .to_string()
        .contains("service 'mcp' is not active in local state"));
}

#[test]
fn render_mesh_bundle_includes_service_ports_and_sample_reference_values() {
    let services = vec![local_state(
        "cai-e2e",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    )];
    let mut sample = BTreeMap::new();
    sample.insert(
        "cai-e2e".to_string(),
        serde_json::json!({
            "measurement.uki.SHA-384": ["abc123"]
        }),
    );
    let reference_values = ReferenceValueArtifacts {
        sample,
        rekor: BTreeMap::new(),
    };

    let bundle = render_mesh_bundle(&services, &reference_values, 7);

    assert_eq!(bundle.generation, 7);
    assert_eq!(bundle.services["cai-e2e"].ports, vec![18789]);
    assert_eq!(
        bundle.services["cai-e2e"].connect,
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))]
    );
    assert_eq!(
        bundle.reference_values["cai-e2e"]["measurement.uki.SHA-384"][0],
        "abc123"
    );
}

#[test]
fn render_mesh_bundle_omits_deleted_services() {
    let mut openclaw = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    let mut mcp = local_state("mcp", vec![3001], Vec::new());
    mcp.phase = "deleted".to_string();
    let mut sample = BTreeMap::new();
    sample.insert(
        "openclaw".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["abc123"]}),
    );
    let reference_values = ReferenceValueArtifacts {
        sample,
        rekor: BTreeMap::new(),
    };

    let bundle = render_mesh_bundle(&[openclaw.clone(), mcp], &reference_values, 7);

    assert!(bundle.services.contains_key("openclaw"));
    assert!(!bundle.services.contains_key("mcp"));
    openclaw.phase = "deleted".to_string();
    let bundle = render_mesh_bundle(&[openclaw], &reference_values, 8);
    assert!(bundle.services.is_empty());
    assert!(bundle.reference_values.is_empty());
}

#[test]
fn connect_requires_public_ip() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state(
        "openclaw",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.deploy.public_ip = None;
    write_state(temp.path(), &service);

    let mut sample = BTreeMap::new();
    sample.insert(
        "openclaw".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["abc123"]}),
    );
    write_mesh_bundle(temp.path(), vec![service], sample);

    let err = render_connect_config(temp.path(), None).unwrap_err();

    assert!(err
        .to_string()
        .contains("service 'openclaw' has no public_ip"));
}

#[test]
fn connect_ignores_services_without_connect_ports() {
    let temp = tempfile::tempdir().unwrap();
    let service = local_state("mcp", vec![3001], Vec::new());
    write_state(temp.path(), &service);

    let err = render_connect_config(temp.path(), None).unwrap_err();

    assert!(err
        .to_string()
        .contains("no active services expose host connect ports"));
}

#[test]
fn connect_renders_all_connect_services() {
    let temp = tempfile::tempdir().unwrap();
    let openclaw = local_state(
        "openclaw",
        vec![49152],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(49152))],
    );
    let worker = local_state(
        "worker",
        vec![49153],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(49153))],
    );
    let mcp = local_state("mcp", vec![3001], Vec::new());
    write_state(temp.path(), &openclaw);
    write_state(temp.path(), &worker);
    write_state(temp.path(), &mcp);

    let mut sample = BTreeMap::new();
    sample.insert(
        "openclaw".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["openclaw-rv"]}),
    );
    sample.insert(
        "worker".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["worker-rv"]}),
    );
    write_mesh_bundle(temp.path(), vec![openclaw, worker, mcp], sample);

    let config = render_connect_config(temp.path(), None).unwrap();

    assert_eq!(config["add_ingress"].as_array().unwrap().len(), 2);
    assert_eq!(config["add_ingress"][0]["mapping"]["out"]["port"], 49152);
    assert_eq!(config["add_ingress"][1]["mapping"]["out"]["port"], 49153);
    assert_eq!(config["add_ingress"][0]["rats_tls"]["multiplex"], true);
    assert_eq!(
        config["add_ingress"][0]["verify"]["attestation_policy"]["type"],
        "path"
    );
    assert!(config["add_ingress"][0]["verify"].get("policy").is_none());
    assert!(config["add_ingress"][0]["verify"]
        .get("policy_ids")
        .is_none());
    assert_eq!(config["client_endpoints"].as_array().unwrap().len(), 2);
    assert_eq!(config["client_endpoints"][0]["service"], "openclaw");
    assert_eq!(config["client_endpoints"][0]["guest_port"], 49152);
    assert_eq!(config["client_endpoints"][0]["local_host"], "127.0.0.1");
    let local_port = config["client_endpoints"][0]["local_port"]
        .as_u64()
        .unwrap();
    assert!(local_port >= 49152);
    assert_eq!(
        config["client_endpoints"][0]["http_base_url"],
        format!("http://127.0.0.1:{local_port}")
    );
}

#[test]
fn connect_service_filter_renders_only_requested_service() {
    let temp = tempfile::tempdir().unwrap();
    let openclaw = local_state(
        "openclaw",
        vec![49152],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(49152))],
    );
    let worker = local_state(
        "worker",
        vec![49153],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(49153))],
    );
    write_state(temp.path(), &openclaw);
    write_state(temp.path(), &worker);

    let mut sample = BTreeMap::new();
    sample.insert(
        "openclaw".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["openclaw-rv"]}),
    );
    sample.insert(
        "worker".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["worker-rv"]}),
    );
    write_mesh_bundle(temp.path(), vec![openclaw, worker], sample);

    let config = render_connect_config(temp.path(), Some("worker")).unwrap();

    assert_eq!(config["add_ingress"].as_array().unwrap().len(), 1);
    assert_eq!(config["add_ingress"][0]["mapping"]["out"]["port"], 49153);
    assert_eq!(config["client_endpoints"].as_array().unwrap().len(), 1);
    assert_eq!(config["client_endpoints"][0]["service"], "worker");
}

#[test]
fn connect_service_filter_rejects_unknown_service() {
    let temp = tempfile::tempdir().unwrap();
    let openclaw = local_state(
        "openclaw",
        vec![49152],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(49152))],
    );
    write_state(temp.path(), &openclaw);
    write_mesh_bundle(
        temp.path(),
        vec![openclaw],
        BTreeMap::from([(
            "openclaw".to_string(),
            serde_json::json!({"measurement.uki.SHA-384": ["openclaw-rv"]}),
        )]),
    );

    let err = render_connect_config(temp.path(), Some("missing")).unwrap_err();

    assert!(err
        .to_string()
        .contains("no local state for service 'missing'"));
}

#[test]
fn render_connect_config_uses_slb_vip_when_set() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = local_state("vllm-inference", vec![8080], vec![ConnectPort::Plain(8080)]);
    service.deploy.slb_vip = Some("10.0.1.100".to_string());
    write_state(temp.path(), &service);

    let mut sample = BTreeMap::new();
    sample.insert(
        "vllm-inference".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["vllm-rv"]}),
    );
    write_mesh_bundle(temp.path(), vec![service.clone()], sample);

    let config = render_connect_config(temp.path(), None).unwrap();

    assert_eq!(
        config["add_ingress"][0]["mapping"]["out"]["host"],
        "10.0.1.100"
    );
}

#[test]
fn render_connect_config_falls_back_to_public_ip_when_no_slb_vip() {
    let temp = tempfile::tempdir().unwrap();
    let service = local_state("vllm-inference", vec![8080], vec![ConnectPort::Plain(8080)]);
    write_state(temp.path(), &service);

    let mut sample = BTreeMap::new();
    sample.insert(
        "vllm-inference".to_string(),
        serde_json::json!({"measurement.uki.SHA-384": ["vllm-rv"]}),
    );
    write_mesh_bundle(temp.path(), vec![service.clone()], sample);

    let config = render_connect_config(temp.path(), None).unwrap();

    // local_state sets public_ip = "39.0.0.1"
    assert_eq!(
        config["add_ingress"][0]["mapping"]["out"]["host"],
        "39.0.0.1"
    );
}

#[test]
fn connect_reference_values_prefers_sample_when_rekor_is_also_present() {
    let bundle = MeshBundle {
        schema: MESH_SCHEMA_VERSION.to_string(),
        generation: 1,
        updated_at: 0,
        reference_values: BTreeMap::from([(
            "openclaw".to_string(),
            serde_json::json!({"measurement.uki.SHA-384": ["sample-rv"]}),
        )]),
        rekor_reference_values: BTreeMap::from([(
            "openclaw".to_string(),
            serde_json::json!({
                "artifact_id": "openclaw-disk",
                "artifact_version": "20260514000000",
                "artifact_type": "uki",
                "rekor_url": "https://rekor.sigstore.dev",
                "rv_name": "measurement.uki.SHA-384"
            }),
        )]),
        services: BTreeMap::new(),
    };

    let values = connect_reference_values(&bundle, "openclaw").unwrap();

    assert_eq!(values[0]["type"], "sample");
    assert_eq!(
        values[0]["payload"]["content"]["measurement.uki.SHA-384"][0],
        "sample-rv"
    );
}

fn test_agent_card(ports: Vec<u16>) -> AgentCard {
    let confidential = AgentCardConfidential {
        id: "peer".to_string(),
        cache_ttl_sec: 300,
        public_ip: "203.0.113.8".to_string(),
        ports: ports
            .iter()
            .copied()
            .map(|port| AgentCardPort {
                name: format!("port-{port}"),
                port,
            })
            .collect(),
        reference_values: None,
        rekor: AgentCardRekor {
            rekor_url: "https://rekor.sigstore.dev".to_string(),
            artifact_id: "peer-disk".to_string(),
            artifact_type: "uki".to_string(),
            artifact_version: "20260514000000".to_string(),
            rv_name: "measurement.uki.SHA-384".to_string(),
        },
        tee: "tdx".to_string(),
    };
    AgentCard {
        protocol_version: "1.0".to_string(),
        name: "peer-openclaw".to_string(),
        description: "peer openclaw".to_string(),
        version: Some("1.0.0".to_string()),
        supported_interfaces: ports
            .iter()
            .map(|port| AgentInterface {
                url: format!("http://203.0.113.8:{port}/a2a"),
                protocol_binding: "JSONRPC".to_string(),
                protocol_version: "1.0".to_string(),
                tenant: None,
            })
            .collect(),
        preferred_transport: Some("JSONRPC".to_string()),
        skills: Vec::new(),
        default_input_modes: vec!["text".to_string()],
        default_output_modes: vec!["text".to_string()],
        capabilities: AgentCardCapabilities {
            extensions: vec![AgentExtension {
                uri: confidential_agent_core::agent_card::CONFIDENTIAL_AGENT_EXTENSION.to_string(),
                description: None,
                required: true,
                params: serde_json::to_value(confidential).unwrap(),
            }],
            ..Default::default()
        },
        provider: None,
        security_schemes: None,
        security: Vec::new(),
        supports_authenticated_extended_card: Some(false),
        signatures: Vec::new(),
    }
}

#[test]
fn from_card_connect_allocates_available_local_ports() {
    let card = test_agent_card(vec![18789, 18790]);

    let config =
        render_agent_card_connect_config_with_port_checker(Path::new("/state"), &card, |port| {
            port == 18789 || port == 50000
        })
        .unwrap();

    assert_eq!(config["control_interface"]["restful"]["port"], 50001);
    assert_eq!(config["add_ingress"].as_array().unwrap().len(), 2);
    assert_eq!(config["add_ingress"][0]["mapping"]["in"]["port"], 18790);
    assert_eq!(config["add_ingress"][0]["mapping"]["out"]["port"], 18789);
    assert_eq!(config["add_ingress"][0]["rats_tls"]["multiplex"], true);
    assert_eq!(
        config["add_ingress"][0]["verify"]["attestation_policy"]["type"],
        "path"
    );
    assert!(config["add_ingress"][0]["verify"].get("policy").is_none());
    assert!(config["add_ingress"][0]["verify"]
        .get("policy_ids")
        .is_none());
    assert_eq!(config["add_ingress"][1]["mapping"]["in"]["port"], 18791);
    assert_eq!(config["add_ingress"][1]["mapping"]["out"]["port"], 18790);
}

#[test]
fn a2a_add_rejects_unknown_scoped_service() {
    let temp = tempfile::tempdir().unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().to_path_buf();

    let err = cmd_a2a(
        &cli,
        &A2aArgs {
            command: A2aCommands::Add {
                agent_card_url: "http://127.0.0.1:8089/.well-known/agent-card.json".to_string(),
                alias: Some("beta".to_string()),
                service: vec!["missing".to_string()],
                signer_issuer: None,
                signer_subject: None,
            },
        },
    )
    .unwrap_err();

    assert!(err
        .to_string()
        .contains("a2a scoped service 'missing' does not exist locally"));
}

#[test]
fn a2a_preview_error_kind_keeps_trust_failures_distinct() {
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::SignatureMissing),
        "unsigned"
    );
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::SignatureVerification(
            "identity mismatch".to_string()
        )),
        "signature_failed"
    );
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::PublicIpHostMismatch {
            declared: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)),
            resolved: vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 11))],
        }),
        "host_mismatch"
    );
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::HostResolution {
            host: "peer.example".to_string(),
            message: "temporary DNS failure".to_string(),
        }),
        "host_mismatch"
    );
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::RekorUrlNotTrusted {
            url: "https://rekor.example".to_string(),
            allowed: vec!["https://rekor.sigstore.dev".to_string()],
        }),
        "rekor_untrusted"
    );
    assert_eq!(
        a2a_cli_preview_error_kind(&AgentCardFetchError::LegacyConfidentialAgentCard),
        "invalid"
    );
}

#[test]
fn collect_sample_reference_values_uses_state_reference_value_path() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("shelter-reference-values.json");
    fs::write(
        &sample,
        r#"{"measurement.uki.SHA-384":["from-build-result"]}"#,
    )
    .unwrap();
    let mut service = local_state(
        "cai-e2e",
        vec![18789],
        vec![(confidential_agent_core::spec::ConnectPort::Plain(18789))],
    );
    service.build.sample_rv = Some(sample);
    let services = vec![service];
    let values = collect_reference_values_from_dir(temp.path(), &services).unwrap();

    assert_eq!(
        values.sample["cai-e2e"]["measurement.uki.SHA-384"][0],
        "from-build-result"
    );
}

#[test]
fn no_proxy_preserves_existing_entries_and_adds_target_host() {
    let value = no_proxy_with_target("localhost,127.0.0.1", "39.105.64.44");

    assert_eq!(value, "localhost,127.0.0.1,39.105.64.44");
}

#[test]
fn no_proxy_does_not_duplicate_target_host() {
    let value = no_proxy_with_target("localhost,39.105.64.44", "39.105.64.44");

    assert_eq!(value, "localhost,39.105.64.44");
}

#[test]
fn direct_challenge_envs_do_not_forward_proxies() {
    let envs = challenge_inject_envs(
        true,
        "39.105.64.44",
        [
            ("HTTP_PROXY", "http://proxy.example:8080"),
            ("HTTPS_PROXY", "http://proxy.example:8080"),
            ("NO_PROXY", "localhost,127.0.0.1"),
        ],
    );

    assert!(!envs.iter().any(|(key, _)| matches!(
        key.as_str(),
        "http_proxy" | "https_proxy" | "all_proxy" | "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY"
    )));
    assert_eq!(
        envs,
        vec![(
            "NO_PROXY".to_string(),
            "localhost,127.0.0.1,39.105.64.44".to_string()
        )]
    );
}

#[test]
fn operator_peering_control_scope_rejects_direct_egress_mismatch() {
    let peerings = PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "34.84.30.0/24".to_string(),
            scope: vec![PeeringScope::Control, PeeringScope::Status],
            note: None,
            added_at: None,
            added_by: None,
        }],
    };

    assert!(!peerings
        .control_cidrs_contain("59.82.126.85".parse().unwrap())
        .unwrap());
}

#[test]
fn operator_peering_control_scope_accepts_direct_egress_match() {
    let peerings = PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "59.82.126.0/24".to_string(),
            scope: vec![PeeringScope::Control, PeeringScope::Status],
            note: None,
            added_at: None,
            added_by: None,
        }],
    };

    assert!(peerings
        .control_cidrs_contain("59.82.126.85".parse().unwrap())
        .unwrap());
}

#[test]
fn proxied_challenge_envs_allow_proxy_for_guest() {
    let envs = challenge_inject_envs(
        false,
        "39.105.64.44",
        [
            ("HTTP_PROXY", "http://proxy.example:8080"),
            ("HTTPS_PROXY", "http://proxy.example:8080"),
            ("NO_PROXY", "localhost,127.0.0.1"),
        ],
    );

    assert!(envs.contains(&(
        "HTTP_PROXY".to_string(),
        "http://proxy.example:8080".to_string()
    )));
    assert!(envs.contains(&("NO_PROXY".to_string(), "localhost,127.0.0.1".to_string())));
    assert!(!envs.iter().any(|(key, value)| {
        (key == "NO_PROXY" || key == "no_proxy") && value.contains("39.105.64.44")
    }));
}

#[test]
fn local_port_allocator_skips_occupied_ports() {
    assert_eq!(allocate_local_port(18789, |_| false).unwrap(), 18789);
    assert_eq!(
        allocate_local_port(18789, |port| port == 18789).unwrap(),
        18790
    );
}

#[test]
fn local_port_allocator_bails_when_no_port_above_preferred_is_free() {
    let err = allocate_local_port(u16::MAX, |_| true).unwrap_err();
    assert!(err
        .to_string()
        .contains("no available local port at or above 65535"));
}

#[test]
fn local_port_allocator_skips_to_first_free_port_above_preferred() {
    // Block a contiguous range [18789, 18793] and confirm the allocator
    // walks forward to the next free slot rather than returning early.
    let occupied = [18789, 18790, 18791, 18792, 18793];
    let port = allocate_local_port(18789, |port| occupied.contains(&port)).unwrap();
    assert_eq!(port, 18794);
}

#[test]
fn inherited_proxy_envs_only_pulls_recognised_proxy_keys() {
    let envs = inherited_proxy_envs_from(
        [
            ("HTTP_PROXY", "http://proxy.example:8080"),
            ("https_proxy", "http://lower.example:8080"),
            ("UNRELATED", "ignored"),
            ("NO_PROXY", "localhost"),
        ],
        None,
    );

    let keys: Vec<&str> = envs.iter().map(|(key, _)| key.as_str()).collect();
    assert!(keys.contains(&"HTTP_PROXY"));
    assert!(keys.contains(&"https_proxy"));
    assert!(keys.contains(&"no_proxy"));
    assert!(keys.contains(&"NO_PROXY"));
    assert!(!keys.contains(&"UNRELATED"));
}

#[test]
fn inherited_proxy_envs_appends_target_to_no_proxy_when_supplied() {
    let envs =
        inherited_proxy_envs_from([("NO_PROXY", "localhost,127.0.0.1")], Some("203.0.113.10"));

    let no_proxy = envs
        .iter()
        .find(|(key, _)| key == "NO_PROXY")
        .map(|(_, value)| value.as_str())
        .unwrap();
    assert_eq!(no_proxy, "localhost,127.0.0.1,203.0.113.10");
}

#[test]
fn inherited_proxy_envs_first_no_proxy_wins_when_both_cases_set() {
    // Both `no_proxy` and `NO_PROXY` exist; the first one observed wins,
    // mirroring how process environments propagate the first
    // occurrence of a duplicated env var.
    let envs = inherited_proxy_envs_from(
        [("no_proxy", "first.win"), ("NO_PROXY", "second.lose")],
        None,
    );
    let no_proxy = envs
        .iter()
        .find(|(key, _)| key == "no_proxy")
        .map(|(_, value)| value.as_str())
        .unwrap();
    assert_eq!(no_proxy, "first.win");
}

#[test]
fn inherited_proxy_envs_returns_empty_when_no_proxy_state_exists() {
    // No proxy keys, no NO_PROXY, and no target host -> empty vec, so we
    // do not pollute the child environment with unrelated knobs.
    let envs: Vec<(String, String)> = inherited_proxy_envs_from([("UNRELATED", "ignored")], None);
    assert!(envs.is_empty());
}

#[test]
fn no_proxy_with_target_dedupes_existing_target_entry() {
    let value = no_proxy_with_target("localhost,203.0.113.10,127.0.0.1", "203.0.113.10");
    assert_eq!(value, "localhost,203.0.113.10,127.0.0.1");
}

#[test]
fn no_proxy_with_target_trims_whitespace_in_existing_entries() {
    let value = no_proxy_with_target("  localhost ,  127.0.0.1 ", "203.0.113.10");
    assert_eq!(value, "localhost,127.0.0.1,203.0.113.10");
}

#[test]
fn replica_status_checks_every_node_and_reports_partial_failure() {
    let mut state = local_state("openclaw", vec![], vec![]);
    state.deploy.instance_ids = vec!["i-a".into(), "i-b".into()];
    state.deploy.instance_public_ips = vec!["192.0.2.1".into(), "192.0.2.2".into()];
    state.deploy.public_ip = Some("lb.example.invalid".into());
    let status: DaemonStatus = serde_json::from_value(serde_json::json!({
        "schema": "confidential-agent/daemon-status/v1", "service_id": "openclaw",
        "phase": "ready", "bootstrap_generation": 1, "mesh_generation": 1,
        "app_ready": true, "mesh_ready": true, "debug_ssh_ready": true,
        "resources": {}, "peers": {}, "mesh_client_ports": {}, "a2a_peers": {},
        "timestamp_unix": 1
    }))
    .unwrap();
    let mut called = Vec::new();
    let nodes = collect_replica_status(&state, |host| {
        called.push(host.to_owned());
        if host.ends_with(".2") {
            bail!("unreachable")
        }
        Ok(status.clone())
    });
    assert_eq!(called, state.deploy.instance_public_ips);
    assert_eq!(nodes[1].instance_id.as_deref(), Some("i-b"));
    let (aggregate, error) = aggregate_replica_status(&nodes);
    let aggregate = aggregate.unwrap();
    assert!(!aggregate.app_ready);
    assert!(!aggregate.mesh_ready);
    assert_eq!(aggregate.phase, "degraded");
    assert!(error.unwrap().contains("i-b"));
    assert_eq!(state.deploy.preferred_injection_ip(), Some("192.0.2.1"));
}

// Regression coverage for independent image and instance lifecycles.
#[test]
fn lifecycle_rm_rejects_path_outside_state_root() {
    let temp = tempfile::tempdir().unwrap();
    let victim = temp.path().join("unrelated-project");
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("keep.txt"), "owned disposable sentinel").unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().join("state");
    cmd_image(
        &cli,
        &ImageArgs {
            command: ImageCommands::Rm {
                service: victim.to_string_lossy().into_owned(),
                force: false,
            },
        },
    )
    .unwrap_err();
    assert!(victim.join("keep.txt").exists());
}

#[test]
fn lifecycle_rm_preserves_publication_and_obeys_operation_lock() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state("builder", vec![], vec![]);
    state.phase = "built".into();
    let mut entry = test_published_image(&state.build.build_id, "0123456789abcdef");
    entry.exported = true;
    state.build.published.insert("pub".into(), entry);
    write_state(temp.path(), &state);
    let lock = lock_service_operation(temp.path(), "builder").unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(cmd_image(
            &cli,
            &ImageArgs {
                command: ImageCommands::Rm {
                    service: "builder".into(),
                    force: false,
                },
            },
        ))
        .unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(lock);
    rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
    worker.join().unwrap();
    let saved = read_service_state_file(&context_paths(temp.path(), "builder").service_state)
        .unwrap()
        .unwrap();
    assert!(saved.build.published["pub"].exported);
}

#[test]
fn lifecycle_list_keeps_older_cloud_only_publication() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state("builder", vec![], vec![]);
    state.phase = "built".into();
    state.build.build_id = "new-build".into();
    state.build.published.insert(
        "old".into(),
        test_published_image("old-build", "0123456789abcdef"),
    );
    write_state(temp.path(), &state);
    let rows = collect_image_entries(temp.path()).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row.build_id == "old-build" && row.published.is_some()));
}

#[test]
fn lifecycle_pending_deploy_preserves_cloud_binding_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = local_state("pending", vec![], vec![]);
    state.phase = "deploying".into();
    state.deploy.instance_id = Some("i-created-before-failure".into());
    state.deploy.terraform_dir = Some(temp.path().join("exact-terraform"));
    let views = status_views(temp.path(), &[state]);
    assert!(views[0].cloud.present);
    assert_eq!(views[0].cloud.observation, "unknown");
    assert!(views[0].cloud.instance_id.is_some());
    assert!(views[0].cloud.resource_name.is_some());
    assert!(views[0].cloud.terraform_dir.is_some());
}

#[test]
fn destroy_before_trustee_deploy_does_not_require_membership() {
    let temp = tempfile::tempdir().unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().into();
    let mut state = local_state("codex", vec![], vec![]);
    state.phase = "built".into();
    state.attestation_mode = "trustee".into();
    state.deploy.public_ip = None;
    state.deploy.private_ip = None;
    write_state(temp.path(), &state);
    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "codex".into(),
        },
    )
    .unwrap();
}

#[test]
fn lifecycle_destroy_published_builder_is_noop() {
    let temp = tempfile::tempdir().unwrap();
    let mut cli = test_cli();
    cli.state_dir = temp.path().into();
    let mut state = local_state("builder", vec![], vec![]);
    state.phase = "built".into();
    state.deploy.public_ip = None;
    state.deploy.private_ip = None;
    state.build.published.insert(
        "pub".into(),
        test_published_image(&state.build.build_id, "0123456789abcdef"),
    );
    write_state(temp.path(), &state);
    write_manifest(temp.path(), "builder", &state.build.build_id);
    let marker = temp.path().join("destroy-was-called");
    cli.shelter_bin = temp.path().join("fake-shelter");
    write_script(&cli.shelter_bin,&format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho 'No instance or deployment named planned-builder' >&2\nexit 1\n",marker.display()));
    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "builder".into(),
        },
    )
    .unwrap();
    assert!(!marker.exists());
    assert_eq!(
        read_service_state_file(&context_paths(temp.path(), "builder").service_state)
            .unwrap()
            .unwrap()
            .phase,
        "built"
    );
}

/// The candidate binary must be built from the integrated Shelter branch. This
/// check runs actual parsers and planners, without creating cloud resources.
#[test]
#[ignore = "requires CA_TEST_SHELTER_BIN pointing to the candidate Shelter binary"]
fn candidate_shelter_accepts_ca_contracts_without_allocating_resources() {
    let candidate =
        PathBuf::from(std::env::var_os("CA_TEST_SHELTER_BIN").expect("set CA_TEST_SHELTER_BIN"));
    assert!(candidate.is_file());
    let root = tempfile::tempdir().unwrap();
    let assets = GuestAssets {
        agentd_bin: root.path().join("confidential-agentd"),
        agentd_service: root.path().join("confidential-agentd.service"),
        gateway_bin: root.path().join("cai-gateway"),
        gateway_service: root.path().join("cai-gateway.service"),
        tng_service: root.path().join("tng.service"),
        fde_config_file: root.path().join("fde.toml"),
        policy_default: root.path().join("default.rego"),
        policy_local_dev: root.path().join("local.rego"),
        guest_setup_script: None,
        extra_files: vec![],
    };
    for path in [
        &assets.agentd_bin,
        &assets.agentd_service,
        &assets.gateway_bin,
        &assets.gateway_service,
        &assets.tng_service,
        &assets.fde_config_file,
        &assets.policy_default,
        &assets.policy_local_dev,
    ] {
        fs::write(path, "").unwrap();
    }
    let base_spec = "schema: confidential-agent/v1\nservice:\n  id: candidate\n  ports: [18789]\n  connect: [18789]\nbuild:\n  image_name: candidate\ndeploy:\n  provider: aliyun\n  image_variant: release\n  instance_type: ecs.g8i.xlarge\n  region: cn-beijing\n  zone_id: cn-beijing-l\nattestation:\n  tee: tdx\n  mode: challenge\n  reference_values: sample\nresources: {}\n";
    let spec = AgentSpec::from_yaml(base_spec, root.path()).unwrap();
    let build = root.path().join("shelter.yaml");
    fs::write(&build, render_build_config(&spec, &assets).unwrap()).unwrap();
    assert!(Command::new(&candidate)
        .args(["builder", "plan", "-f"])
        .arg(&build)
        .output()
        .unwrap()
        .status
        .success());
    let build_before = fs::read(&build).unwrap();
    let work = root.path().join("work");
    let invoke = |args: Vec<OsString>| {
        Command::new(&candidate)
            .arg("--work-dir")
            .arg(&work)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for (mode, slb) in [
        ("challenge", None),
        ("trustee", None),
        ("challenge", Some("nlb")),
        ("trustee", Some("alb")),
    ] {
        let mut source = base_spec.replace("mode: challenge", &format!("mode: {mode}"));
        if let Some(slb) = slb {
            source = source.replace("  zone_id: cn-beijing-l\n", &format!("  zone_id: cn-beijing-l\n  disk_gb: 80\n  replicas: 3\n  slb: {{enabled: true, slb_type: {slb}}}\n"));
            if slb == "alb" {
                source = source.replace(
                    "  connect: [18789]",
                    "  connect: [{port: 18789, encryption: ohttp}]",
                );
            }
        }
        let spec = AgentSpec::from_yaml(&source, root.path()).unwrap();
        let runtime = root.path().join(format!("{mode}-runtime.yaml"));
        let options = ShelterRenderOptions {
            deploy_resource_name: Some(format!("candidate-{mode}")),
            deploy_user_data: (mode == "trustee")
                .then(|| "#cloud-config\nwrite_files: []\n".into()),
            ..Default::default()
        };
        fs::write(&runtime, render_runtime_config(&spec, &options).unwrap()).unwrap();
        let release_runtime = root.path().join(format!("{mode}-release-runtime.yaml"));
        fs::write(
            &release_runtime,
            confidential_agent_shelter::render_image_runtime_target(
                &spec,
                &options,
                Some("m-candidate-shared-image"),
            )
            .unwrap(),
        )
        .unwrap();
        let release_validation = invoke(vec![
            "cloud".into(),
            "validate".into(),
            "-c".into(),
            release_runtime.clone().into_os_string(),
        ]);
        assert!(
            release_validation.status.success(),
            "candidate rejected published-image runtime: {}",
            String::from_utf8_lossy(&release_validation.stderr)
        );
        let output = invoke(vec![
            "cloud".into(),
            "validate".into(),
            "-c".into(),
            runtime.clone().into_os_string(),
        ]);
        assert!(
            output.status.success(),
            "candidate rejected {mode} runtime: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let invalid_runtime = root.path().join("invalid-runtime.yaml");
        let source = fs::read_to_string(&runtime).unwrap();
        for invalid in [
            source.replace("attestation: disabled", "attestation: verified"),
            source.replace("tee: tdx", "tee: unknown"),
        ] {
            fs::write(&invalid_runtime, invalid).unwrap();
            let rejected = invoke(vec![
                "cloud".into(),
                "validate".into(),
                "-c".into(),
                invalid_runtime.clone().into_os_string(),
            ]);
            assert!(
                !rejected.status.success(),
                "candidate accepted an invalid external attestation policy"
            );
        }
        let prepared = PreparedConfig {
            image: None,
            rendered_config: build.clone(),
            shelter_build_id: "missing-candidate-image".into(),
            shelter_work_dir: work.clone(),
            build_result: root.path().join("build-result.json"),
            deploy_result: root.path().join("deploy-result.json"),
            deploy_names: Some(DeployNames::new(&spec)),
            terraform_dir: None,
            debug_ssh: None,
            cloud_image_id: None,
        };
        fs::copy(&runtime, prepared.runtime_config()).unwrap();
        let output = Command::new(&candidate)
            .args(deploy_shelter_args(&prepared))
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "a missing image must never launch resources"
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !error.contains("unexpected argument") && !error.contains("unrecognized subcommand"),
            "invalid CA run arguments: {error}"
        );
        for args in [
            vec![
                "cloud".into(),
                "network".into(),
                "update".into(),
                "missing-instance".into(),
                "-c".into(),
                runtime.clone().into_os_string(),
                "--target".into(),
                "deploy".into(),
            ],
            vec!["cloud".into(), "inspect".into(), "missing-instance".into()],
            vec![
                "cloud".into(),
                "image".into(),
                "inspect-release".into(),
                root.path().join("missing-release.json").into_os_string(),
                "--metadata-only".into(),
                "--release-digest".into(),
                format!("sha256:{}", "a".repeat(64)).into(),
            ],
            vec![
                "image".into(),
                "verify".into(),
                root.path().join("missing-artifact.json").into_os_string(),
                "--format".into(),
                "json".into(),
            ],
            vec![
                "cloud".into(),
                "image".into(),
                "release".into(),
                "missing-image".into(),
                "--runtime-metadata".into(),
                root.path().join("missing-runtime.json").into_os_string(),
                "--output".into(),
                root.path().join("release.json").into_os_string(),
            ],
            vec![
                "cloud".into(),
                "run".into(),
                "--release".into(),
                root.path().join("missing-release.json").into_os_string(),
                "--release-digest".into(),
                format!("sha256:{}", "a".repeat(64)).into(),
                "-c".into(),
                release_runtime.into_os_string(),
                "--target".into(),
                "deploy".into(),
                "--name".into(),
                "candidate-release".into(),
            ],
        ] {
            let output = invoke(args);
            assert!(!output.status.success());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                !error.contains("unexpected argument")
                    && !error.contains("unrecognized subcommand"),
                "invalid CA lifecycle arguments: {error}"
            );
        }
    }
    let remove = invoke(vec!["cloud".into(), "rm".into(), "missing-instance".into()]);
    let error = String::from_utf8_lossy(&remove.stderr);
    assert!(
        !error.contains("unexpected argument") && !error.contains("unrecognized subcommand"),
        "invalid CA removal arguments: {error}"
    );
    let legacy = invoke(vec![
        "run".into(),
        "missing-image".into(),
        "--no-build".into(),
    ]);
    assert!(!legacy.status.success());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("unexpected argument"));
    assert_eq!(fs::read(build).unwrap(), build_before);
    assert!(
        !work.join("deploy").exists(),
        "validation allocated deployment state"
    );

    // A real pre-allocation rejection creates no identity. Its recorded CA
    // attempt must still be deletable through the managed lifecycle command.
    let mut cli = test_cli();
    cli.shelter_bin = candidate;
    cli.state_dir = root.path().into();
    let mut state = local_state("candidate", vec![], vec![]);
    state.phase = "deploying".into();
    state.deploy.private_ip = None;
    state.deploy.public_ip = None;
    write_state(&cli.state_dir, &state);
    write_manifest(&cli.state_dir, "candidate", &state.build.build_id);
    let paths = context_paths(&cli.state_dir, "candidate");
    let mut manifest = read_build_manifest(&paths.manifest).unwrap();
    manifest.shelter_work_dir = work.clone();
    write_json_atomic(&paths.manifest, &manifest).unwrap();
    cmd_destroy(
        &cli,
        &DestroyArgs {
            service: "candidate".into(),
        },
    )
    .unwrap();
    assert_eq!(
        read_service_state_file(&paths.service_state)
            .unwrap()
            .unwrap()
            .phase,
        "deleted"
    );
    assert!(!work.join("deploy").exists());
}

#[test]
fn rekor_publication_binds_the_requested_measurement_and_version() {
    let dir = tempfile::tempdir().unwrap();
    let generator = dir.path().join("generator");
    write_script(&generator, "#!/bin/sh\nprintf '%s\\n' \"$@\" > arguments\n");
    let reference = dir.path().join("reference.json");
    let values = serde_json::json!({
        "measurement.uki.SHA-384":["b".repeat(96)],
        "measurement.uki.SHA-256":["a".repeat(64)],
        "shelter.reference-values":{"rootfs":{}}
    });
    write_json_atomic(&reference, &values).unwrap();
    for (configured, expected) in [
        (None, "image-release-1-disk"),
        (Some("app"), "app-disk"),
        (Some("app-disk"), "app-disk"),
    ] {
        let config = serde_json::from_value(serde_json::json!({
            "cosign_key": dir.path().join("cosign.key"),
            "artifact_id": configured, "slsa_generator":generator,
            "artifact_version": configured.map(|_| "v2"),
            "rv_name": configured.map(|_| "measurement.uki.SHA-256"),
            "rekor_url": "https://rekor.example"
        }))
        .unwrap();
        let published = build_image::publish_reference(
            &test_cli(),
            &config,
            dir.path(),
            "image-release-1",
            &reference,
            &values,
        )
        .unwrap();
        let bank = if configured.is_some() {
            "measurement.uki.SHA-256"
        } else {
            "measurement.uki.SHA-384"
        };
        let version = if configured.is_some() {
            "v2".to_owned()
        } else {
            format!("sha256:{}", sha256_file(&reference).unwrap())
        };
        let input: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("rekor-input.json")).unwrap())
                .unwrap();
        assert_eq!(input, serde_json::json!({(bank):values[bank]}));
        assert_eq!(published["artifact_id"], expected);
        assert_eq!(published["artifact_type"], "uki");
        assert_eq!(published["artifact_version"], version);
        let args = fs::read_to_string(dir.path().join("arguments")).unwrap();
        for (flag, value) in [
            ("--artifact-id", expected),
            ("--artifact-version", version.as_str()),
            ("--rekor-url", "https://rekor.example"),
        ] {
            assert!(args
                .lines()
                .collect::<Vec<_>>()
                .windows(2)
                .any(|pair| pair == [flag, value]));
        }
    }
}
