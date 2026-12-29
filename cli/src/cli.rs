use clap::{Args, Parser, Subcommand, ValueEnum};
use std::ffi::OsString;
use std::path::PathBuf;

fn default_tools_dir() -> PathBuf {
    #[cfg(not(feature = "full"))]
    if let Ok(executable) = std::env::current_exe() {
        if let Some(bin) = executable
            .parent()
            .filter(|dir| dir.join("shelter").is_file())
        {
            return bin.to_owned();
        }
    }
    PathBuf::from("/usr/libexec/cagent/bin")
}

fn default_state_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
        .join(".confidential-agent")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn default_state_dir_uses_home_when_set() {
        let _guard = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("HOME");
        std::env::set_var("HOME", "/tmp/ca-home");

        assert_eq!(
            default_state_dir(),
            PathBuf::from("/tmp/ca-home/.confidential-agent")
        );

        if let Some(value) = previous {
            std::env::set_var("HOME", value);
        } else {
            std::env::remove_var("HOME");
        }
    }

    #[test]
    fn default_state_dir_falls_back_to_root_without_home() {
        let _guard = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("HOME");
        std::env::remove_var("HOME");

        assert_eq!(
            default_state_dir(),
            PathBuf::from("/root/.confidential-agent")
        );

        if let Some(value) = previous {
            std::env::set_var("HOME", value);
        }
    }

    #[test]
    fn tui_args_have_safe_refresh_defaults_and_validate_ranges() {
        let cli = Cli::try_parse_from(["confidential-agent", "tui"]).unwrap();
        match cli.command {
            Commands::Tui(args) => {
                assert_eq!(args.service, None);
                assert_eq!(args.refresh, 2);
                assert_eq!(args.attestation_refresh, 60);
            }
            other => panic!("expected tui command, got {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "confidential-agent",
            "tui",
            "--service",
            "agent-a",
            "--refresh",
            "5",
            "--attestation-refresh",
            "0",
        ])
        .unwrap();
        match cli.command {
            Commands::Tui(args) => {
                assert_eq!(args.service.as_deref(), Some("agent-a"));
                assert_eq!(args.refresh, 5);
                assert_eq!(args.attestation_refresh, 0);
            }
            other => panic!("expected tui command, got {other:?}"),
        }

        assert!(Cli::try_parse_from(["confidential-agent", "tui", "--refresh", "0"]).is_err());
        assert!(Cli::try_parse_from([
            "confidential-agent",
            "tui",
            "--attestation-refresh",
            "3601"
        ])
        .is_err());
    }

    #[test]
    fn trustee_commands_parse_global_configuration_and_service_sync() {
        let configured = Cli::try_parse_from([
            "confidential-agent",
            "trustee",
            "configure",
            "--url",
            "https://trustee.example",
            "--admin-key",
            "/tmp/admin.key",
        ])
        .unwrap();
        match configured.command {
            Commands::Trustee(TrusteeArgs {
                command:
                    TrusteeCommands::Configure {
                        url,
                        management_url,
                        admin_key,
                        ca_cert,
                        force,
                    },
            }) => {
                assert_eq!(url, "https://trustee.example");
                assert_eq!(management_url, None);
                assert_eq!(admin_key, PathBuf::from("/tmp/admin.key"));
                assert_eq!(ca_cert, None);
                assert!(!force);
            }
            other => panic!("expected trustee configure command, got {other:?}"),
        }

        let sync = Cli::try_parse_from([
            "confidential-agent",
            "trustee",
            "sync",
            "--service",
            "agent-a",
        ])
        .unwrap();
        match sync.command {
            Commands::Trustee(TrusteeArgs {
                command: TrusteeCommands::Sync { service },
            }) => assert_eq!(service.as_deref(), Some("agent-a")),
            other => panic!("expected trustee sync command, got {other:?}"),
        }
    }
}

#[cfg(feature = "full")]
pub(crate) const EDITION: &str = "full";
#[cfg(not(feature = "full"))]
pub(crate) const EDITION: &str = "deploy-only";

#[cfg(any(feature = "full", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum BuildBackend {
    Docker,
    Native,
}

#[derive(Debug, Parser)]
#[command(name = "confidential-agent")]
#[command(about = format!("Confidential Agent host CLI ({EDITION})"))]
#[command(version)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,

    #[arg(
        long,
        env = "CA_SHELTER_BIN",
        default_value = "shelter",
        global = true,
        hide = true
    )]
    pub(crate) shelter_bin: PathBuf,

    /// Run Shelter builds and disk inspection in Docker or on this host.
    #[cfg(any(feature = "full", test))]
    #[arg(
        long,
        env = "CA_BUILD_BACKEND",
        default_value = "docker",
        value_enum,
        global = true
    )]
    pub(crate) build_backend: BuildBackend,

    #[arg(long, default_value_os_t = default_state_dir(), global = true)]
    pub(crate) state_dir: PathBuf,

    #[arg(
        long,
        env = "CA_TOOLS_DIR",
        default_value_os_t = default_tools_dir(),
        global = true
    )]
    pub(crate) tools_dir: PathBuf,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    Init(InitArgs),
    Build(BuildArgs),
    Deploy(DeployArgs),
    Docs(DocsArgs),
    Spec(SpecArgs),
    Key(KeyArgs),
    Trustee(TrusteeArgs),
    /// Re-inject resources into a managed instance, including after a challenge-mode reboot.
    Inject(InjectArgs),
    #[command(hide = true)]
    Mesh(MeshArgs),
    Connect(ConnectArgs),
    Peering(PeeringArgs),
    A2a(A2aArgs),
    Migrate(MigrateArgs),
    /// Check host upgrade compatibility or bind verified legacy deployment inputs.
    Upgrade(UpgradeArgs),
    Image(ImageArgs),
    Ssh(SshArgs),
    Tui(TuiArgs),
    Status(StatusArgs),
    Report(ReportArgs),
    Destroy(DestroyArgs),
    /// Forget a deleted instance or unpublished builder's local records.
    Forget(DestroyArgs),
    Version,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub(crate) enum InitTarget {
    Openclaw,
    #[value(name = "openclaw-vllm")]
    OpenclawVllm,
    Hermes,
    Codex,
    #[value(name = "claude-code", alias = "claudecode")]
    Claudecode,
    Qodercli,
    Opencode,
    Pi,
    Dsh,
    #[value(name = "vllm-inference")]
    VllmInference,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub(crate) enum InitReferenceValues {
    Sample,
    Rekor,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub(crate) enum InitStage {
    Build,
    Deploy,
}

#[derive(Debug, Clone, Args)]
pub(crate) struct InitArgs {
    #[arg(value_enum)]
    pub(crate) target: Option<InitTarget>,
    /// Omit the target with `--stage build` for the shared CPU image. CPU targets default to `deploy`.
    #[arg(long, value_enum)]
    pub(crate) stage: Option<InitStage>,
    /// Instance or builder ID and output subdirectory (defaults to the application or allinone-builder).
    #[arg(long)]
    pub(crate) service_id: Option<String>,
    /// Override standard mode (gateway: OpenClaw/Hermes; app-server: Codex; web: OpenCode/DSH; cli: SSH).
    #[arg(long, value_parser = ["cli", "gateway", "app-server", "web"])]
    pub(crate) harness_mode: Option<String>,
    /// Path to image-release.json for the published image.
    #[arg(long)]
    pub(crate) image_release: Option<PathBuf>,
    /// Trusted full sha256:... digest of the image-release.json document.
    #[arg(long)]
    pub(crate) release_digest: Option<String>,
    /// Optional full sha256: version pin; default: read from the authenticated release.
    #[arg(long)]
    pub(crate) manifest: Option<String>,
    /// Use an existing cloud image in the deployment region.
    #[arg(long)]
    pub(crate) image_id: Option<String>,
    #[arg(long, default_value = "./confidential-agent-init")]
    pub(crate) output_dir: PathBuf,
    #[arg(long)]
    pub(crate) force: bool,
    #[arg(long)]
    pub(crate) non_interactive: bool,
    #[arg(long)]
    pub(crate) region: Option<String>,
    #[arg(long)]
    pub(crate) zone_id: Option<String>,
    #[arg(long)]
    pub(crate) instance_type: Option<String>,
    #[arg(long)]
    pub(crate) disk_gb: Option<u32>,
    /// Number of replicas in one load-balanced service. Staged gateway deployments
    /// use NLB; vllm-inference uses ALB + OHTTP. CLI instances use separate service IDs.
    #[arg(long, default_value_t = 1)]
    pub(crate) replicas: u32,
    #[arg(long, value_enum)]
    pub(crate) reference_values: Option<InitReferenceValues>,
    #[arg(long)]
    pub(crate) cosign_key: Option<PathBuf>,
    #[arg(long, default_value = "/usr/libexec/cagent/slsa/slsa-generator")]
    pub(crate) slsa_generator: PathBuf,
    #[arg(long, env = "DASHSCOPE_API_KEY")]
    pub(crate) dashscope_api_key: Option<String>,
    #[arg(
        long,
        default_value = "https://dashscope.aliyuncs.com/compatible-mode/v1"
    )]
    pub(crate) dashscope_base_url: String,
    #[arg(long, default_value = "https://dashscope.aliyuncs.com/apps/anthropic")]
    pub(crate) dashscope_anthropic_base_url: String,
    #[arg(
        long,
        env = "DASHSCOPE_MODEL",
        help = format!("Model name (default: {})", confidential_agent_core::software::version("bailian_model"))
    )]
    pub(crate) model: Option<String>,
    #[arg(long, env = "CA_GATEWAY_TOKEN")]
    pub(crate) gateway_token: Option<String>,
    #[arg(long)]
    pub(crate) disable_pep: bool,
    /// OpenClaw version for the dedicated OpenClaw+vLLM image.
    #[arg(long, default_value_t = confidential_agent_core::software::version("openclaw"))]
    pub(crate) openclaw_version: String,
    /// Node.js version for the dedicated OpenClaw+vLLM image.
    #[arg(long, default_value_t = confidential_agent_core::software::version("node"))]
    pub(crate) node_version: String,
    #[arg(long, default_value = "https://registry.npmmirror.com/")]
    pub(crate) npm_registry: String,
    #[arg(long, default_value = "Qwen/Qwen3.6-35B-A3B")]
    pub(crate) vllm_model_id: String,
    #[arg(long, default_value = "/opt/models/Qwen3.6-35B-A3B")]
    pub(crate) vllm_model_dir: String,
    #[arg(long, default_value = "Qwen3.6-35B-A3B")]
    pub(crate) vllm_served_model_name: String,
    #[arg(long)]
    pub(crate) vllm_port: Option<u16>,
    #[arg(long, default_value = "0.36.0")]
    pub(crate) vllm_version: String,
    #[arg(long, default_value = "release")]
    pub(crate) vllm_build_variants: String,
    #[arg(long)]
    pub(crate) model_key_file: Option<PathBuf>,
    #[arg(long)]
    pub(crate) oss_bucket: Option<String>,
    #[arg(long, default_value = "https://oss-cn-beijing-internal.aliyuncs.com")]
    pub(crate) oss_endpoint: String,
    #[arg(long)]
    pub(crate) enable_dingtalk: bool,
    #[arg(long, env = "DINGTALK_BOT_CLIENT_ID")]
    pub(crate) dingtalk_client_id: Option<String>,
    #[arg(long, env = "DINGTALK_BOT_CLIENT_SECRET")]
    pub(crate) dingtalk_client_secret: Option<String>,
    #[arg(long)]
    pub(crate) hermes_api_server_key: Option<String>,
    #[arg(long)]
    pub(crate) codex_app_server_token: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct BuildArgs {
    #[arg(long, default_value = "confidential-agent.yaml")]
    pub(crate) spec: PathBuf,
    #[arg(long, hide = true)]
    pub(crate) render_only: bool,
}

#[derive(Debug, Args)]
pub(crate) struct DeployArgs {
    /// Existing shared/marketplace image in the deployment region.
    #[arg(long)]
    pub(crate) image_id: Option<String>,
    #[arg(long, default_value = "confidential-agent.yaml")]
    pub(crate) spec: PathBuf,
    /// Resume resource delivery for an instance whose infrastructure is already deployed
    #[arg(long, conflicts_with = "render_only")]
    pub(crate) resume: bool,
    #[arg(long, hide = true)]
    pub(crate) skip_inject: bool,
    #[arg(long, hide = true)]
    pub(crate) render_only: bool,
    #[arg(long, env = "CA_SKIP_PEERING_CHECK")]
    pub(crate) skip_peering_check: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum OutputFormat {
    Markdown,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum DocsTopic {
    Overview,
    Workflow,
    Appspec,
    Ops,
}

#[derive(Debug, Args)]
pub(crate) struct DocsArgs {
    #[arg(value_enum)]
    pub(crate) topic: DocsTopic,
    #[arg(long, value_enum, default_value = "markdown")]
    pub(crate) format: OutputFormat,
}

#[derive(Debug, Args)]
pub(crate) struct SpecArgs {
    #[command(subcommand)]
    pub(crate) command: SpecCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum SpecCommands {
    Schema {
        #[arg(long, value_enum, default_value = "markdown")]
        format: OutputFormat,
    },
    Validate {
        #[arg(long, default_value = "confidential-agent.yaml")]
        spec: PathBuf,
        #[arg(long, value_enum, default_value = "markdown")]
        format: OutputFormat,
    },
}

#[derive(Debug, Args)]
pub(crate) struct KeyArgs {
    #[command(subcommand)]
    pub(crate) command: KeyCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum KeyCommands {
    #[command(name = "generate-cosign")]
    GenerateCosign {
        #[arg(long, default_value = "./cosign")]
        output_key_prefix: PathBuf,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Args)]
pub(crate) struct TrusteeArgs {
    #[command(subcommand)]
    pub(crate) command: TrusteeCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum TrusteeCommands {
    Configure {
        #[arg(long, help = "Guest-visible KBS base URL (without /kbs/v0)")]
        url: String,
        #[arg(
            long,
            help = "CLI management base URL; defaults to --url (without /kbs/v0)"
        )]
        management_url: Option<String>,
        #[arg(long, help = "Ed25519 PKCS#8 PEM management private key")]
        admin_key: PathBuf,
        #[arg(long, help = "Optional PEM CA certificate for HTTPS")]
        ca_cert: Option<PathBuf>,
        #[arg(long, help = "Replace an existing configuration")]
        force: bool,
    },
    Show {
        #[arg(long)]
        json: bool,
    },
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Sync {
        #[arg(long)]
        service: Option<String>,
    },
    Adopt {
        #[arg(long)]
        attestation_policy_sha256: String,
        #[arg(long)]
        resource_policy_sha256: String,
    },
    Prune {
        #[arg(long, help = "Delete stale resources; default is a dry run")]
        apply: bool,
    },
}

#[derive(Debug, Args)]
pub(crate) struct InjectArgs {
    /// Deployment AppSpec for the managed service.
    #[arg(long)]
    pub(crate) spec: PathBuf,
    /// Recorded public or private IP of the instance to inject.
    #[arg(long)]
    pub(crate) target_ip: String,
    #[arg(long, env = "CA_SKIP_PEERING_CHECK")]
    pub(crate) skip_peering_check: bool,
}

#[derive(Debug, Args)]
pub(crate) struct MeshArgs {
    #[command(subcommand)]
    pub(crate) command: MeshCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum MeshCommands {
    Sync {
        #[arg(long)]
        service: Option<String>,
    },
}

#[derive(Debug, Args)]
pub(crate) struct ConnectArgs {
    #[arg(long, hide = true)]
    pub(crate) render_only: bool,
    #[arg(long)]
    pub(crate) from_card: Option<String>,
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[command(subcommand)]
    pub(crate) command: Option<ConnectCommands>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ConnectCommands {
    Start(ConnectStartArgs),
    Stop(ConnectStopArgs),
}

#[derive(Debug, Args)]
pub(crate) struct ConnectStartArgs {
    /// Probe a recorded physical replica through the protected connection.
    #[arg(long, requires = "service", conflicts_with = "from_card")]
    pub(crate) instance_id: Option<String>,
    #[arg(long)]
    pub(crate) from_card: Option<String>,
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[arg(long, default_value = "connect-ready.json")]
    pub(crate) ready_json: PathBuf,
    #[arg(long, default_value_t = 120)]
    pub(crate) wait_ready: u64,
    #[arg(long)]
    pub(crate) log_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct ConnectStopArgs {
    #[arg(long, default_value = "connect-ready.json")]
    pub(crate) ready_json: PathBuf,
}

#[derive(Debug, Args)]
pub(crate) struct PeeringArgs {
    #[command(subcommand)]
    pub(crate) command: PeeringCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PeeringCommands {
    Add {
        #[arg(long)]
        role: String,
        #[arg(long)]
        cidr: String,
        #[arg(long)]
        label: String,
        #[arg(long, value_delimiter = ',')]
        scope: Vec<String>,
        #[arg(long)]
        note: Option<String>,
    },
    List,
    Show {
        label: String,
    },
    Remove {
        label: String,
    },
    Apply {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Args)]
pub(crate) struct A2aArgs {
    #[command(subcommand)]
    pub(crate) command: A2aCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum A2aCommands {
    Add {
        agent_card_url: String,
        #[arg(long)]
        alias: Option<String>,
        #[arg(long, value_delimiter = ',')]
        service: Vec<String>,
        #[arg(
            long,
            help = "Expected OIDC issuer for the peer AgentCard Sigstore keyless signature"
        )]
        signer_issuer: Option<String>,
        #[arg(
            long,
            help = "Expected certificate identity/subject for the peer AgentCard Sigstore keyless signature"
        )]
        signer_subject: Option<String>,
    },
    Remove {
        alias_or_url: String,
    },
    List,
    Show {
        alias_or_url: String,
    },
    Sync {
        #[arg(long)]
        alias: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Args)]
pub(crate) struct MigrateArgs {
    pub(crate) spec: PathBuf,
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[arg(long)]
    pub(crate) peerings_out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct UpgradeArgs {
    #[command(subcommand)]
    pub(crate) command: UpgradeCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum UpgradeCommands {
    /// Check existing deployments before replacing the host CLI or rebooting guests.
    Check,
    /// Freeze legacy inputs using historical Trustee disk digests and recorded identities.
    BindInputs {
        #[arg(long)]
        service: String,
    },
}

#[derive(Debug, Args)]
pub(crate) struct ImageArgs {
    #[command(subcommand)]
    pub(crate) command: ImageCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ImageCommands {
    /// Verify a local Shelter artifact, including disk and boot contents.
    #[cfg(any(feature = "full", test))]
    Verify {
        manifest: PathBuf,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Rm {
        /// Remove local build payloads; retain publication and instance records.
        service: String,
        #[arg(long, short)]
        force: bool,
    },
    Publish(ImagePublishArgs),
    /// Find an available regional ECS image matching a release.
    Resolve {
        #[arg(long)]
        image_release: PathBuf,
        #[arg(long)]
        release_digest: String,
        #[arg(long)]
        region: String,
    },
    /// Export authenticated public metadata for deploying this image elsewhere.
    Export {
        service: String,
        #[arg(long)]
        /// Existing shared or marketplace image. Omit to export a portable release with no cloud mapping.
        image_id: Option<String>,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        region: Option<String>,
        #[arg(long)]
        variant: Option<String>,
    },
    Unpublish(ImageUnpublishArgs),
    Prune(ImagePruneArgs),
}

#[derive(Debug, Args)]
pub(crate) struct ImagePublishArgs {
    /// Service whose local build is to be published.
    #[arg(required_unless_present = "artifact", conflicts_with = "artifact")]
    pub(crate) service: Option<String>,
    #[arg(long, conflicts_with = "artifact")]
    pub(crate) spec: Option<PathBuf>,
    /// Local Shelter artifact directory or artifact-manifest.json.
    #[arg(long, requires_all = ["image_release", "release_digest", "region"], conflicts_with = "variant")]
    pub(crate) artifact: Option<PathBuf>,
    #[arg(long, requires = "artifact")]
    pub(crate) image_release: Option<PathBuf>,
    #[arg(long, requires = "artifact")]
    pub(crate) release_digest: Option<String>,
    /// Also inspect disk structure and boot evidence with Shelter's Linux disk tools.
    #[arg(long, requires = "artifact")]
    pub(crate) verify_disk: bool,
    /// Write the resulting cloud image information as JSON.
    #[arg(long)]
    pub(crate) output: Option<PathBuf>,
    #[arg(long, help = "Target region; defaults to deploy.region in the spec")]
    pub(crate) region: Option<String>,
    #[arg(long, help = "Image variant; defaults to deploy.image_variant")]
    pub(crate) variant: Option<String>,
    #[arg(long, help = "Do not wait for ECS image import completion")]
    pub(crate) no_wait: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ImageUnpublishArgs {
    /// Local builder service or Shelter manifest digest of an imported artifact.
    pub(crate) service: String,
    #[arg(long)]
    pub(crate) region: Option<String>,
    #[arg(long)]
    pub(crate) variant: Option<String>,
    #[arg(long)]
    pub(crate) image_id: Option<String>,
    #[arg(long, short)]
    pub(crate) force: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ImagePruneArgs {
    #[arg(long)]
    pub(crate) dry_run: bool,
    #[arg(long)]
    pub(crate) all: bool,
}

#[derive(Debug, Args)]
pub(crate) struct StatusArgs {
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[arg(long)]
    pub(crate) json: bool,
    #[arg(long, help = "Query read-only status from live guest daemons")]
    pub(crate) live: bool,
}

#[derive(Debug, Args)]
pub(crate) struct TuiArgs {
    #[arg(long, help = "Start with a single local service")]
    pub(crate) service: Option<String>,
    #[arg(
        long,
        default_value_t = 2,
        value_parser = clap::value_parser!(u64).range(1..=60),
        help = "Guest daemon refresh interval in seconds"
    )]
    pub(crate) refresh: u64,
    #[arg(
        long,
        default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(0..=3600),
        help = "Remote evidence verification interval in seconds; 0 disables automatic checks"
    )]
    pub(crate) attestation_refresh: u64,
}

#[derive(Debug, Args)]
pub(crate) struct SshArgs {
    pub(crate) service: String,
    /// Select a recorded physical replica for management SSH.
    #[arg(long)]
    pub(crate) instance_id: Option<String>,
    /// Private key matching the public key baked into a published debug image.
    #[arg(short = 'i', long)]
    pub(crate) identity_file: Option<PathBuf>,
    /// Allocate a terminal for an interactive remote command; scripts keep no PTY
    #[arg(short = 't', long)]
    pub(crate) tty: bool,
    #[arg(last = true)]
    pub(crate) ssh_args: Vec<OsString>,
}

#[derive(Debug, Args)]
pub(crate) struct ReportArgs {
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[arg(long)]
    pub(crate) include_a2a: bool,
    #[arg(long)]
    pub(crate) json: bool,
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct DestroyArgs {
    pub(crate) service: String,
}
