use std::{path::PathBuf, process::ExitCode};

use clap::Parser;
use lloggs::LoggingArgs;
use seedling_core::runtime::mesh::control::DIRECTORY;
use seedling_linux::{mesh_control, mesh_link, mesh_networks::ExcludedBy, tpm::Tpm};
use seedling_mesh::{
    connections::{ConnectionLog, system_clock},
    files::Directory,
    link::Link,
    networks,
    port::Port,
    process::Process,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::watch,
};
use tracing::{error, info, warn};

/// Keeps this host's place in a mesh. The Seedling daemon starts and directs
/// it.
#[derive(Parser)]
#[command(name = "seedling-mesh", version)]
struct Args {
    #[command(flatten)]
    logging: LoggingArgs,

    /// The daemon's data directory
    #[arg(long, default_value = "/var/lib/seedling")]
    data_dir: PathBuf,

    /// UDP port to use in place of the mesh's own, for testing
    #[arg(long, default_value_t = grove::address::MESH_PORT)]
    port: u16,

    // spec: LIC#package-contents
    /// Print Seedling's licence notice and the licences of the third-party
    /// packages in it, and exit
    #[arg(long)]
    licences: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut _guard = lloggs::PreArgs::parse_with_env("SEEDLING_LOG")
        .setup()
        .unwrap_or_else(|error| {
            warn!("logging setup: {error}");
            None
        });
    let args = Args::parse();

    // spec: LIC#package-contents
    if args.licences {
        let written =
            seedling_licences::write_all(seedling_licences::listing(), &mut std::io::stdout());
        return match written {
            Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
                error!("writing the licences: {error}");
                ExitCode::FAILURE
            }
            _ => ExitCode::SUCCESS,
        };
    }

    if _guard.is_none() {
        let setup = args.logging.setup(|verbosity| match verbosity {
            0 => "seedling=info,grove=info,warn,netlink_packet_route::link::buffer_tool=off",
            1 => "seedling=debug,grove=debug,warn,netlink_packet_route::link::buffer_tool=off",
            2 => "info",
            3 => "seedling=debug,grove=debug,info",
            4 => "debug",
            5 => "seedling=trace,grove=trace,debug",
            _ => "trace",
        });
        _guard = setup.map(Some).unwrap_or_else(|error| {
            warn!("logging setup: {error}");
            None
        });
    }

    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("cannot run the mesh: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> std::io::Result<()> {
    let mut stopped = signal(SignalKind::terminate())?;
    let mut interrupted = signal(SignalKind::interrupt())?;

    // spec: MPRC#mesh-directory-contents
    let directory = Directory::new(args.data_dir.join(DIRECTORY), Box::new(Tpm))?;
    let listener = mesh_control::listen(&directory.socket()).await?;
    let (excluded, excluded_follows) = watch::channel(ExcludedBy::default());
    let (held, held_follows) = watch::channel(None);
    let (link, clients) = Link::start(mesh_link::attach)?;
    let log = ConnectionLog::start(directory.connection_log(), system_clock())?;
    let port = Port::new(args.port);
    let process = Process::new(directory, port, held_follows, excluded, link, log);
    info!(
        version = env!("CARGO_PKG_VERSION"),
        "the mesh process is up"
    );

    let answers = process.clone();
    let serve = mesh_control::serve(listener, move |request| answers.clone().answer(request));
    tokio::select! {
        () = serve => {}
        () = process.clone().run(clients) => {}
        () = networks::follow(excluded_follows, held) => {}
        _ = stopped.recv() => {}
        _ = interrupted.recv() => {}
    }
    // spec: MWIR#closing-connections
    process.stop().await;
    Ok(())
}
