use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand, ValueEnum};
use minemu::{
    CliError, DEFAULT_MAX_TICKS, RunOptions, TestReport, package_manifest, run_image, run_test,
    run_tui,
};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "minemu",
    version,
    about = "Package, boot, and test A32 teaching-platform images.",
    long_about = "Package independently linked A32 kernel and user ELFs into a system image, boot it in an interactive terminal UI, or run it headlessly through the deterministic test runtime.",
    after_help = "Examples:\n  minemu image minimum-template/image/minimum.toml --output minimum-template/image/build/minimum.img\n  minemu run minimum-template/image/build/minimum.img --boot-rom minimum-template/bootloader/bootloader.bin\n  minemu test conformance/baseline/test.toml"
)]
struct Cli {
    /// Write structured diagnostics to a file instead of the terminal.
    #[arg(long, global = true, value_name = "PATH")]
    log_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Package kernel and user ELFs into a versioned system-ROM image.
    Image {
        /// TOML manifest naming the kernel ELF and optional user modules.
        #[arg(value_name = "MANIFEST")]
        manifest: PathBuf,
        /// Destination path for the versioned system-ROM image.
        #[arg(short, long, value_name = "IMAGE")]
        output: PathBuf,
    },
    /// Boot a system image in the terminal UI, or run it headlessly.
    Run {
        /// Versioned system-ROM image produced by `minemu image`.
        #[arg(value_name = "IMAGE")]
        image: PathBuf,
        /// Raw 64-KiB platform firmware mapped at the reset vector.
        #[arg(long, value_name = "BOOT_ROM")]
        boot_rom: PathBuf,
        /// Legacy unit-0 host raw-disk attachment.
        #[arg(short = 'm', long, conflicts_with = "block0_media")]
        block_media: Option<PathBuf>,
        /// Optional host raw-disk file explicitly attached as block unit 0.
        #[arg(long)]
        block0_media: Option<PathBuf>,
        /// Optional host raw-disk file attached as block unit 1.
        #[arg(long)]
        block1_media: Option<PathBuf>,
        /// Headless virtual-time deadline (default: 100000).
        #[arg(short = 't', long, requires = "headless")]
        ticks: Option<u64>,
        /// Run without the terminal UI and stop at the tick deadline.
        #[arg(long)]
        headless: bool,
    },
    /// Run scheduled UART input and assertions from a TOML test manifest.
    ///
    /// Exits 0 when every assertion passes, 1 when an assertion fails, and 2
    /// for manifest, setup, or emulator runtime errors.
    Test {
        /// TOML test manifest naming a system image and expected observations.
        #[arg(value_name = "MANIFEST")]
        manifest: PathBuf,
        /// Result format: `text` prints failures and captured output to stderr;
        /// `json` prints a report of every assertion.
        #[arg(long, value_enum, default_value_t = ReportFormat::Text)]
        report: ReportFormat,
        /// Also write the JSON report to PATH, in either format. With
        /// `--report json`, nothing is printed to standard output.
        #[arg(long, value_name = "PATH")]
        report_file: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ReportFormat {
    Text,
    Json,
}

/// Exit status for a failed assertion; other errors use [`EXIT_ERROR`].
const EXIT_ASSERTION_FAILED: u8 = 1;
/// Exit status for manifest, setup, and runtime errors from `minemu test`.
const EXIT_ERROR: u8 = 2;
/// Lines of captured UART output shown after a failed text-mode test.
const FAILURE_OUTPUT_LINES: usize = 20;

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = init_logging(cli.log_file.as_deref()) {
        eprintln!("minemu: {error}");
        return ExitCode::FAILURE;
    }
    if let Command::Test {
        manifest,
        report,
        report_file,
    } = cli.command
    {
        return test(&manifest, report, report_file.as_deref());
    }
    match execute(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("minemu: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging(path: Option<&Path>) -> minemu::Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| CliError::LogFile {
            path: path.into(),
            source,
        })?;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(filter)
        .with_writer(file)
        .try_init()
        .map_err(|error| CliError::Tracing(error.to_string()))
}

fn execute(command: Command) -> minemu::Result<()> {
    match command {
        Command::Image { manifest, output } => {
            let image = package_manifest(manifest)?;
            fs::write(&output, image.bytes()).map_err(|source| CliError::Write {
                path: output,
                source,
            })
        }
        Command::Run {
            image,
            boot_rom,
            block_media,
            block0_media,
            block1_media,
            ticks,
            headless,
        } => {
            let block0_media = block0_media.or(block_media);
            if !headless {
                return run_tui(image, boot_rom, block0_media, block1_media);
            }
            let result = run_image(RunOptions {
                image,
                boot_rom,
                block_media_path: block0_media,
                block1_media_path: block1_media,
                instruction_batch: None,
                max_ticks: ticks.unwrap_or(DEFAULT_MAX_TICKS),
                inputs: Vec::new(),
            })?;
            print!("{}", String::from_utf8_lossy(&result.uart0_output));
            eprint!("{}", String::from_utf8_lossy(&result.uart1_output));
            if result.failed() {
                return Err(CliError::Assertion(
                    "emulator terminated with a runtime failure".into(),
                ));
            }
            Ok(())
        }
        Command::Test { .. } => unreachable!("handled before dispatch"),
    }
}

/// Runs one test manifest and reports it in the requested format.
fn test(manifest: &Path, format: ReportFormat, report_file: Option<&Path>) -> ExitCode {
    let report = run_test(manifest);
    let json = || serde_json::to_string_pretty(&report).expect("test reports serialize");
    if let Some(path) = report_file
        && let Err(source) = fs::write(path, json() + "\n")
    {
        eprintln!(
            "minemu: {}",
            CliError::Write {
                path: path.into(),
                source
            }
        );
        return ExitCode::from(EXIT_ERROR);
    }
    match format {
        ReportFormat::Json if report_file.is_none() => println!("{}", json()),
        ReportFormat::Json => {}
        ReportFormat::Text => print_failures(&report),
    }
    ExitCode::from(exit_status(&report))
}

/// 0 when every assertion passes, 1 when one fails, 2 for any error.
fn exit_status(report: &TestReport) -> u8 {
    if report.error.is_some() {
        EXIT_ERROR
    } else if report.passed {
        0
    } else {
        EXIT_ASSERTION_FAILED
    }
}

/// Prints an error or every failed assertion, followed by the end of the
/// captured output. A passing test prints nothing.
fn print_failures(report: &TestReport) {
    if let Some(error) = &report.error {
        eprintln!("minemu: {error}");
    } else if report.passed {
        return;
    }
    for failure in report.failures() {
        eprintln!("minemu: headless assertion failed: {}", failure.describe());
    }
    for (name, output) in [("UART0", &report.uart0), ("UART1", &report.uart1)] {
        if output.is_empty() {
            continue;
        }
        let lines = output.lines().collect::<Vec<_>>();
        let shown = &lines[lines.len().saturating_sub(FAILURE_OUTPUT_LINES)..];
        eprintln!("--- {name} output (last {} lines) ---", shown.len());
        for line in shown {
            eprintln!("{line}");
        }
    }
    if !report.trace.is_empty() {
        let values = report
            .trace
            .iter()
            .map(|value| format!("{value:#010x}"))
            .collect::<Vec<_>>();
        eprintln!("--- trace values ---\n{}", values.join(" "));
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{Cli, Command};

    #[test]
    fn test_exit_status_separates_failures_from_errors() {
        let mut report = minemu::run_test("missing.toml");
        assert_eq!(super::exit_status(&report), 2);
        report.error = None;
        assert_eq!(super::exit_status(&report), 1);
        report.passed = true;
        assert_eq!(super::exit_status(&report), 0);
    }

    #[test]
    fn generated_help_describes_tui_first_run_mode() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("boot it in an interactive terminal UI"));

        let run = Cli::command()
            .find_subcommand("run")
            .expect("run subcommand")
            .clone()
            .render_long_help()
            .to_string();
        assert!(run.contains("Boot a system image in the terminal UI"));
        assert!(run.contains("Headless virtual-time deadline"));
    }

    #[test]
    fn ticks_requires_explicit_headless_mode() {
        assert!(
            Cli::try_parse_from([
                "minemu",
                "run",
                "image.bin",
                "--boot-rom",
                "boot.bin",
                "--ticks",
                "1",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "minemu",
                "run",
                "image.bin",
                "--boot-rom",
                "boot.bin",
                "--headless",
                "--ticks",
                "1",
            ])
            .is_ok()
        );
    }

    #[test]
    fn block_media_flags_preserve_unit_zero_alias_and_allow_unit_one() {
        let cli = Cli::try_parse_from([
            "minemu",
            "run",
            "image.bin",
            "--boot-rom",
            "boot.bin",
            "--block-media",
            "disk.img",
            "--block1-media",
            "swap.img",
        ])
        .unwrap();
        let Command::Run {
            block_media,
            block0_media,
            block1_media,
            ..
        } = cli.command
        else {
            panic!("expected run command");
        };
        assert_eq!(block_media.unwrap(), std::path::PathBuf::from("disk.img"));
        assert!(block0_media.is_none());
        assert_eq!(block1_media.unwrap(), std::path::PathBuf::from("swap.img"));

        assert!(
            Cli::try_parse_from([
                "minemu",
                "run",
                "image.bin",
                "--boot-rom",
                "boot.bin",
                "--block-media",
                "disk.img",
                "--block0-media",
                "other.img",
            ])
            .is_err()
        );
    }
}
