use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use minemu_core::{DEFAULT_EVENT_CAPACITY, Machine, PhysicalMemory};
use minemu_platform::{
    BOOT_ROM_BASE, BOOT_ROM_SIZE, CPSR_MODE_MASK, InspectionRequest, MemRegion, MmuInspection,
    ObservableEvent, PhysicalAddress, PhysicalRange,
};
use minemu_runtime::{
    LifecycleState, RuntimeConfig, RuntimeError, RuntimeHandle, RuntimeInspection,
    RuntimeInspectionRequest, RuntimeStatus, ScheduledUartInput, UartPort,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    CliError, Result,
    paths::{manifest_root, read, read_toml, resolve},
};

/// Virtual-time budget for headless runs that do not specify one.
pub const DEFAULT_MAX_TICKS: u64 = 100_000;

/// Options for bounded headless execution of a system image.
#[derive(Clone, Debug)]
pub struct RunOptions {
    pub image: PathBuf,
    pub boot_rom: PathBuf,
    pub block_media_path: Option<PathBuf>,
    pub block1_media_path: Option<PathBuf>,
    pub instruction_batch: Option<NonZeroUsize>,
    pub max_ticks: u64,
    pub inputs: Vec<HeadlessInput>,
}

/// The files and settings that define one emulated system.
pub(crate) struct SystemSpec<'a> {
    pub(crate) image: &'a Path,
    pub(crate) boot_rom: &'a Path,
    pub(crate) block_media: [Option<PathBuf>; 2],
    pub(crate) instruction_batch: Option<NonZeroUsize>,
}

/// How a newly spawned runtime begins executing.
enum RuntimeStart<'a> {
    /// Interactive: wait for the user to resume.
    Paused,
    /// Headless: run with scheduled input until a virtual-time deadline.
    RunningUntil {
        deadline: u64,
        inputs: &'a [HeadlessInput],
    },
}

/// One UART byte sequence injected once virtual time reaches `at_tick`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadlessInput {
    pub at_tick: u64,
    pub uart: u8,
    pub data: String,
}

/// One byte pattern written to physical RAM before reset firmware executes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RamPrefill {
    pub address: u32,
    pub length: u32,
    pub value: u8,
}

/// Declarative headless test file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadlessTest {
    pub image: PathBuf,
    pub boot_rom: PathBuf,
    pub block_media: Option<PathBuf>,
    pub block0_media: Option<PathBuf>,
    pub block1_media: Option<PathBuf>,
    pub instruction_batch: Option<NonZeroUsize>,
    #[serde(default = "default_max_ticks")]
    pub max_ticks: u64,
    #[serde(default)]
    pub inputs: Vec<HeadlessInput>,
    #[serde(default)]
    pub ram_prefill: Vec<RamPrefill>,
    pub assert: HeadlessAssertion,
}

/// Supported headless assertions over execution and shutdown snapshots.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadlessAssertion {
    pub uart0_contains: Option<String>,
    pub uart1_contains: Option<String>,
    pub uart0_equals: Option<String>,
    pub uart1_equals: Option<String>,
    #[serde(default)]
    pub uart0_not_contains: Vec<String>,
    #[serde(default)]
    pub uart1_not_contains: Vec<String>,
    pub ticks_at_least: Option<u64>,
    pub execution_lifecycle: Option<ExpectedExecutionLifecycle>,
    pub shutdown_lifecycle: Option<ExpectedShutdownLifecycle>,
    pub mmu_enabled: Option<bool>,
    pub cpu_mode: Option<ExpectedCpuMode>,
    pub fault_status: Option<u32>,
    pub trace_values: Option<Vec<u32>>,
    pub trace_contains: Option<Vec<u32>>,
    #[serde(default)]
    pub block_media: Vec<BlockMediaAssertion>,
}

/// Outcome of one manifest assertion.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AssertionOutcome {
    /// Manifest field the outcome belongs to, e.g. `uart0_contains`.
    pub name: String,
    pub passed: bool,
    /// What the assertion requires.
    pub expected: String,
    /// What was observed instead; present only when the assertion failed.
    pub actual: Option<String>,
}

impl AssertionOutcome {
    fn check(name: impl Into<String>, passed: bool, expected: String, actual: String) -> Self {
        Self {
            name: name.into(),
            passed,
            expected,
            actual: (!passed).then_some(actual),
        }
    }

    /// One-line description of a failure.
    pub fn describe(&self) -> String {
        match &self.actual {
            Some(actual) => format!("{}: expected {}, got {}", self.name, self.expected, actual),
            None => format!("{}: {}", self.name, self.expected),
        }
    }
}

fn hex_list(values: &[u32]) -> String {
    let values = values
        .iter()
        .map(|value| format!("{value:#010x}"))
        .collect::<Vec<_>>();
    format!("[{}]", values.join(", "))
}

/// Complete, machine-readable result of one `minemu test` manifest.
#[derive(Clone, Debug, Serialize)]
pub struct TestReport {
    pub manifest: PathBuf,
    /// Whether the run completed without error and every assertion passed.
    pub passed: bool,
    /// Manifest, setup, or emulator runtime error; assertions are not evaluated.
    pub error: Option<String>,
    pub ticks: Option<u64>,
    pub execution_lifecycle: Option<String>,
    pub shutdown_lifecycle: Option<String>,
    pub assertions: Vec<AssertionOutcome>,
    /// Retained UART output (the newest bytes), decoded lossily as UTF-8.
    pub uart0: String,
    pub uart1: String,
    pub trace: Vec<u32>,
}

impl TestReport {
    /// The assertions that failed.
    pub fn failures(&self) -> impl Iterator<Item = &AssertionOutcome> {
        self.assertions.iter().filter(|outcome| !outcome.passed)
    }
}

/// Expected bytes at one offset in the attached block media.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockMediaAssertion {
    #[serde(default, deserialize_with = "deserialize_block_unit")]
    pub unit: u8,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Lifecycle accepted for the pre-shutdown execution snapshot.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExpectedExecutionLifecycle {
    Paused,
    Stopped,
}

/// Final lifecycle accepted after the headless runner requests shutdown.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExpectedShutdownLifecycle {
    Stopped,
}

/// A32 processor mode expected in the paused execution snapshot.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum ExpectedCpuMode {
    User,
    Fiq,
    Irq,
    Supervisor,
    Abort,
    Undefined,
    System,
}

impl ExpectedCpuMode {
    const fn bits(self) -> u32 {
        match self {
            Self::User => 0x10,
            Self::Fiq => 0x11,
            Self::Irq => 0x12,
            Self::Supervisor => 0x13,
            Self::Abort => 0x17,
            Self::Undefined => 0x1b,
            Self::System => 0x1f,
        }
    }
}

/// Result of a bounded run suitable for CLI output or test assertions.
#[derive(Clone, Debug)]
pub struct RunResult {
    pub execution_status: RuntimeStatus,
    pub shutdown_status: RuntimeStatus,
    pub uart0_output: Vec<u8>,
    pub uart1_output: Vec<u8>,
    pub mmu: Option<MmuInspection>,
    pub cpu_mode: Option<u32>,
    pub events: Vec<ObservableEvent>,
}

impl RunResult {
    /// Returns whether the runtime failed during execution or shutdown.
    pub fn failed(&self) -> bool {
        self.execution_status.lifecycle == LifecycleState::Failed
            || self.shutdown_status.lifecycle == LifecycleState::Failed
    }
}

/// Machine state captured while the headless runtime is paused.
#[derive(Default)]
struct PausedSnapshot {
    uart0_output: Vec<u8>,
    uart1_output: Vec<u8>,
    mmu: Option<MmuInspection>,
    cpu_mode: Option<u32>,
    events: Vec<ObservableEvent>,
}

/// Loads a system image and runs it headlessly for a bounded virtual-time budget.
pub fn run_image(options: RunOptions) -> Result<RunResult> {
    run_image_with_prefill(options, &[])
}

fn run_image_with_prefill(options: RunOptions, ram_prefill: &[RamPrefill]) -> Result<RunResult> {
    let runtime = spawn_runtime(
        SystemSpec {
            image: &options.image,
            boot_rom: &options.boot_rom,
            block_media: [options.block_media_path, options.block1_media_path],
            instruction_batch: options.instruction_batch,
        },
        ram_prefill,
        RuntimeStart::RunningUntil {
            deadline: options.max_ticks,
            inputs: &options.inputs,
        },
    )?;

    // The runtime pauses itself at the deadline, or stops or fails first.
    while !matches!(
        runtime.status().lifecycle,
        LifecycleState::Paused | LifecycleState::Stopped | LifecycleState::Failed
    ) {
        thread::sleep(Duration::from_millis(1));
    }
    let execution_status = runtime.status();
    let snapshot = if execution_status.lifecycle == LifecycleState::Paused {
        capture_snapshot(&runtime)?
    } else {
        PausedSnapshot::default()
    };
    runtime
        .shutdown()
        .map_err(|error| CliError::RuntimeFailed(format!("shutdown: {error}")))?;
    Ok(RunResult {
        execution_status,
        shutdown_status: runtime.status(),
        uart0_output: snapshot.uart0_output,
        uart1_output: snapshot.uart1_output,
        mmu: snapshot.mmu,
        cpu_mode: snapshot.cpu_mode,
        events: snapshot.events,
    })
}

fn capture_snapshot(runtime: &RuntimeHandle) -> Result<PausedSnapshot> {
    let machine = |request| inspect(runtime, RuntimeInspectionRequest::Machine(request));
    let RuntimeInspection::Peripherals(peripherals) = machine(InspectionRequest::Peripherals)?
    else {
        unreachable!("peripheral inspection has a fixed response type")
    };
    let RuntimeInspection::Mmu(mmu) = machine(InspectionRequest::Mmu)? else {
        unreachable!("MMU inspection has a fixed response type")
    };
    let RuntimeInspection::Events(events) = machine(InspectionRequest::Events)? else {
        unreachable!("event inspection has a fixed response type")
    };
    let RuntimeInspection::Execution(execution) = inspect(
        runtime,
        RuntimeInspectionRequest::Execution {
            address: None,
            before: 0,
            after: 4,
        },
    )?
    else {
        unreachable!("execution inspection has a fixed response type")
    };
    Ok(PausedSnapshot {
        uart0_output: peripherals.uart0.tx_history,
        uart1_output: peripherals.uart1.tx_history,
        mmu: Some(mmu),
        cpu_mode: Some(execution.cpsr & CPSR_MODE_MASK),
        events,
    })
}

/// Performs one inspection on the emulator thread and waits for its result.
fn inspect(
    runtime: &RuntimeHandle,
    request: RuntimeInspectionRequest,
) -> Result<RuntimeInspection> {
    let failed = |error: &dyn std::fmt::Display| {
        CliError::RuntimeFailed(format!("inspection {request:?}: {error}"))
    };
    let response = runtime
        .request_inspection(request.clone())
        .map_err(|error| failed(&error))?;
    response
        .recv()
        .map_err(|_| failed(&RuntimeError::Stopped))?
        .map_err(|error| failed(&error))
}

/// Spawns a paused interactive runtime.
pub(crate) fn start_runtime(spec: SystemSpec<'_>) -> Result<RuntimeHandle> {
    spawn_runtime(spec, &[], RuntimeStart::Paused)
}

fn spawn_runtime(
    spec: SystemSpec<'_>,
    ram_prefill: &[RamPrefill],
    start: RuntimeStart<'_>,
) -> Result<RuntimeHandle> {
    let image = minemu_image::SystemImage::parse(&read(spec.image)?)?;
    let boot_rom = read(spec.boot_rom)?;
    if boot_rom.len() != BOOT_ROM_SIZE as usize {
        return Err(CliError::InvalidBootRomSize {
            path: spec.boot_rom.into(),
            expected: BOOT_ROM_SIZE as usize,
            actual: boot_rom.len(),
        });
    }
    let config = runtime_config(&boot_rom, &image, spec, ram_prefill, start)?;
    RuntimeHandle::spawn(config).map_err(|error| CliError::Runtime(error.to_string()))
}

/// Loads and executes a declarative headless test manifest, failing on the
/// first failed assertion.
pub fn run_headless(path: impl AsRef<Path>) -> Result<RunResult> {
    let (result, outcomes) = execute_test(path.as_ref())?;
    runtime_failure(&result)?;
    match outcomes.into_iter().find(|outcome| !outcome.passed) {
        Some(failure) => Err(CliError::Assertion(failure.describe())),
        None => Ok(result),
    }
}

/// Runs a manifest and reports every assertion outcome. Errors are recorded
/// in the report rather than returned.
pub fn run_test(path: impl AsRef<Path>) -> TestReport {
    let path = path.as_ref();
    let mut report = TestReport {
        manifest: path.to_path_buf(),
        passed: false,
        error: None,
        ticks: None,
        execution_lifecycle: None,
        shutdown_lifecycle: None,
        assertions: Vec::new(),
        uart0: String::new(),
        uart1: String::new(),
        trace: Vec::new(),
    };
    let (result, outcomes) = match execute_test(path) {
        Ok(run) => run,
        Err(error) => {
            report.error = Some(error.to_string());
            return report;
        }
    };
    report.ticks = Some(result.execution_status.machine.ticks);
    report.execution_lifecycle = Some(lifecycle_name(result.execution_status.lifecycle));
    report.shutdown_lifecycle = Some(lifecycle_name(result.shutdown_status.lifecycle));
    report.uart0 = String::from_utf8_lossy(&result.uart0_output).into_owned();
    report.uart1 = String::from_utf8_lossy(&result.uart1_output).into_owned();
    report.trace = trace_values(&result);
    match runtime_failure(&result) {
        Err(error) => report.error = Some(error.to_string()),
        Ok(()) => {
            report.passed = outcomes.iter().all(|outcome| outcome.passed);
            report.assertions = outcomes;
        }
    }
    report
}

/// Runs a manifest and evaluates every assertion. Returns an error only for
/// manifest and setup problems.
fn execute_test(path: &Path) -> Result<(RunResult, Vec<AssertionOutcome>)> {
    let test: HeadlessTest = read_toml(path)?;
    if !test.assert.has_expectations() {
        return Err(CliError::Assertion(
            "headless tests require at least one assertion".into(),
        ));
    }
    let root = manifest_root(path);
    let [block0_media_path, block1_media_path] = resolve_block_media_paths(&test, root)?;
    let result = run_image_with_prefill(
        RunOptions {
            image: resolve(root, &test.image),
            boot_rom: resolve(root, &test.boot_rom),
            block_media_path: block0_media_path.clone(),
            block1_media_path: block1_media_path.clone(),
            instruction_batch: test.instruction_batch,
            max_ticks: test.max_ticks,
            inputs: test.inputs,
        },
        &test.ram_prefill,
    )?;
    let mut outcomes = evaluate(&result, &test.assert);
    outcomes.extend(block_media_outcomes(
        [block0_media_path.as_deref(), block1_media_path.as_deref()],
        &test.assert.block_media,
    )?);
    Ok((result, outcomes))
}

fn lifecycle_name(lifecycle: LifecycleState) -> String {
    format!("{lifecycle:?}").to_lowercase()
}

fn trace_values(result: &RunResult) -> Vec<u32> {
    result
        .events
        .iter()
        .filter_map(|event| match event {
            ObservableEvent::Trace(event) => Some(event.value),
            ObservableEvent::Exception(_) => None,
        })
        .collect()
}

fn resolve_block_media_paths(test: &HeadlessTest, root: &Path) -> Result<[Option<PathBuf>; 2]> {
    if test.block_media.is_some() && test.block0_media.is_some() {
        return Err(CliError::Assertion(
            "block_media and block0_media cannot be used together".into(),
        ));
    }
    let block0_media_path = test
        .block0_media
        .as_ref()
        .or(test.block_media.as_ref())
        .map(|path| resolve(root, path));
    let block1_media_path = test.block1_media.as_deref().map(|path| resolve(root, path));
    Ok([block0_media_path, block1_media_path])
}

fn runtime_config(
    boot_rom: &[u8],
    image: &minemu_image::SystemImage,
    spec: SystemSpec<'_>,
    ram_prefill: &[RamPrefill],
    start: RuntimeStart<'_>,
) -> Result<RuntimeConfig> {
    let memory = PhysicalMemory::with_roms(boot_rom, image.bytes())
        .map_err(|error| CliError::Runtime(format!("loading ROMs: {error}")))?;
    let mut config =
        RuntimeConfig::new(Machine::new(memory, DEFAULT_EVENT_CAPACITY), BOOT_ROM_BASE);
    [config.block_media_path, config.block1_media_path] = spec.block_media;
    if let Some(instruction_batch) = spec.instruction_batch {
        config.instruction_batch = instruction_batch.get();
    }
    match start {
        RuntimeStart::Paused => config.start_paused = true,
        RuntimeStart::RunningUntil { deadline, inputs } => {
            config.execution_deadline = Some(deadline);
            config.scheduled_uart = inputs
                .iter()
                .map(|input| {
                    Ok(ScheduledUartInput {
                        at_tick: input.at_tick,
                        port: port(input.uart)?,
                        bytes: input.data.as_bytes().to_vec(),
                    })
                })
                .collect::<Result<_>>()?;
        }
    }
    for fill in ram_prefill {
        config.initial_ram_writes.push(prefill_write(fill)?);
    }
    Ok(config)
}

/// Validates one RAM prefill and returns the write it describes.
fn prefill_write(fill: &RamPrefill) -> Result<(PhysicalAddress, Vec<u8>)> {
    let address = PhysicalAddress::new(fill.address);
    let range = PhysicalRange::new(address, fill.length).map_err(|_| {
        CliError::Assertion(format!(
            "RAM prefill at {:#010x} must have a nonzero in-range length",
            fill.address
        ))
    })?;
    if !MemRegion::Ram.range().contains_range(range) {
        return Err(CliError::Assertion(format!(
            "RAM prefill at {:#010x} with length {} is outside physical RAM",
            fill.address, fill.length
        )));
    }
    Ok((address, vec![fill.value; fill.length as usize]))
}

/// Fails with the first failed assertion, for callers that need only pass/fail.
#[cfg(test)]
fn assert_result(result: &RunResult, assertion: &HeadlessAssertion) -> Result<()> {
    runtime_failure(result)?;
    match evaluate(result, assertion)
        .into_iter()
        .find(|outcome| !outcome.passed)
    {
        Some(failure) => Err(CliError::Assertion(failure.describe())),
        None => Ok(()),
    }
}

/// Reports an emulator runtime failure, in which case assertions are meaningless.
fn runtime_failure(result: &RunResult) -> Result<()> {
    if !result.failed() {
        return Ok(());
    }
    let detail = result
        .execution_status
        .last_error
        .as_deref()
        .or(result.shutdown_status.last_error.as_deref())
        .unwrap_or("unknown runtime failure");
    Err(CliError::RuntimeFailed(detail.to_owned()))
}

/// Evaluates every snapshot assertion in manifest order.
fn evaluate(result: &RunResult, assertion: &HeadlessAssertion) -> Vec<AssertionOutcome> {
    let mut outcomes = Vec::new();
    let mut check = |name: &str, passed: bool, expected: String, actual: String| {
        outcomes.push(AssertionOutcome::check(name, passed, expected, actual));
    };
    let uart = [
        (
            "UART0",
            "uart0",
            String::from_utf8_lossy(&result.uart0_output),
        ),
        (
            "UART1",
            "uart1",
            String::from_utf8_lossy(&result.uart1_output),
        ),
    ];
    let expectations = [
        (
            &assertion.uart0_contains,
            &assertion.uart0_equals,
            &assertion.uart0_not_contains,
        ),
        (
            &assertion.uart1_contains,
            &assertion.uart1_equals,
            &assertion.uart1_not_contains,
        ),
    ];
    for ((label, field, output), (contains, equals, not_contains)) in uart.iter().zip(expectations)
    {
        if let Some(expected) = contains {
            check(
                &format!("{field}_contains"),
                output.contains(expected.as_str()),
                format!("{label} output containing {expected:?}"),
                format!("{label} output without it"),
            );
        }
        if let Some(expected) = equals {
            check(
                &format!("{field}_equals"),
                output == expected,
                format!("{label} output {expected:?}"),
                format!("{output:?}"),
            );
        }
        for forbidden in not_contains {
            check(
                &format!("{field}_not_contains"),
                !output.contains(forbidden.as_str()),
                format!("{label} output without {forbidden:?}"),
                format!("{label} output containing it"),
            );
        }
    }
    let ticks = result.execution_status.machine.ticks;
    if let Some(expected) = assertion.ticks_at_least {
        check(
            "ticks_at_least",
            ticks >= expected,
            format!("at least {expected} ticks"),
            format!("{ticks}"),
        );
    }
    if let Some(expected) = &assertion.execution_lifecycle {
        let actual = result.execution_status.lifecycle;
        check(
            "execution_lifecycle",
            matches!(
                (expected, actual),
                (ExpectedExecutionLifecycle::Paused, LifecycleState::Paused)
                    | (ExpectedExecutionLifecycle::Stopped, LifecycleState::Stopped)
            ),
            format!("{expected:?}"),
            format!("{actual:?}"),
        );
    }
    if let Some(expected) = &assertion.shutdown_lifecycle {
        let actual = result.shutdown_status.lifecycle;
        check(
            "shutdown_lifecycle",
            matches!(
                (expected, actual),
                (ExpectedShutdownLifecycle::Stopped, LifecycleState::Stopped)
            ),
            format!("{expected:?}"),
            format!("{actual:?}"),
        );
    }
    if let Some(expected) = assertion.mmu_enabled {
        let actual = result.mmu.map(|mmu| mmu.enabled);
        check(
            "mmu_enabled",
            actual == Some(expected),
            format!("{expected}"),
            actual.map_or_else(|| "no MMU snapshot".into(), |actual| actual.to_string()),
        );
    }
    if let Some(expected) = assertion.cpu_mode {
        check(
            "cpu_mode",
            result.cpu_mode == Some(expected.bits()),
            format!("{expected:?} mode"),
            result.cpu_mode.map_or_else(
                || "no CPU snapshot".into(),
                |bits| format!("mode bits {bits:#04x}"),
            ),
        );
    }
    if let Some(expected) = assertion.fault_status {
        let actual = result
            .mmu
            .and_then(|mmu| mmu.last_fault_status)
            .map(|status| status.raw());
        check(
            "fault_status",
            actual == Some(expected),
            format!("fault status {expected:#010x}"),
            actual.map_or_else(|| "no fault".into(), |status| format!("{status:#010x}")),
        );
    }
    let trace = trace_values(result);
    if let Some(expected) = &assertion.trace_values {
        check(
            "trace_values",
            &trace == expected,
            format!("trace values {}", hex_list(expected)),
            hex_list(&trace),
        );
    }
    if let Some(expected) = &assertion.trace_contains {
        let mut remaining = trace.iter();
        let found = expected
            .iter()
            .all(|value| remaining.any(|actual| actual == value));
        check(
            "trace_contains",
            found,
            format!("trace values containing {} in order", hex_list(expected)),
            hex_list(&trace),
        );
    }
    outcomes
}

impl HeadlessAssertion {
    fn has_expectations(&self) -> bool {
        self.uart0_contains.is_some()
            || self.uart1_contains.is_some()
            || self.uart0_equals.is_some()
            || self.uart1_equals.is_some()
            || !self.uart0_not_contains.is_empty()
            || !self.uart1_not_contains.is_empty()
            || self.trace_contains.is_some()
            || self.ticks_at_least.is_some()
            || self.execution_lifecycle.is_some()
            || self.shutdown_lifecycle.is_some()
            || self.mmu_enabled.is_some()
            || self.cpu_mode.is_some()
            || self.fault_status.is_some()
            || self.trace_values.is_some()
            || !self.block_media.is_empty()
    }
}

/// Checks persisted media after shutdown. A missing or unreadable media file is
/// a setup error; out-of-range regions and mismatches are failed assertions.
fn block_media_outcomes(
    paths: [Option<&Path>; 2],
    assertions: &[BlockMediaAssertion],
) -> Result<Vec<AssertionOutcome>> {
    assertions
        .iter()
        .map(|assertion| {
            let path = paths[usize::from(assertion.unit)].ok_or_else(|| {
                CliError::Assertion(format!(
                    "block media assertion for unit {} requires an attached media path",
                    assertion.unit
                ))
            })?;
            Ok(block_media_outcome(&read(path)?, assertion, path))
        })
        .collect()
}

fn block_media_outcome(
    media: &[u8],
    assertion: &BlockMediaAssertion,
    path: &Path,
) -> AssertionOutcome {
    let expected = format!(
        "block unit {} media {} to hold {:?} at offset {}",
        assertion.unit,
        path.display(),
        assertion.bytes,
        assertion.offset
    );
    let region = usize::try_from(assertion.offset)
        .ok()
        .and_then(|start| Some(start..start.checked_add(assertion.bytes.len())?))
        .and_then(|range| media.get(range));
    match region {
        Some(actual) => AssertionOutcome::check(
            "block_media",
            actual == assertion.bytes,
            expected,
            format!("{actual:?}"),
        ),
        None => AssertionOutcome::check(
            "block_media",
            false,
            expected,
            format!(
                "a region of length {} out of range for {} bytes",
                assertion.bytes.len(),
                media.len()
            ),
        ),
    }
}

fn deserialize_block_unit<'de, D>(deserializer: D) -> std::result::Result<u8, D::Error>
where
    D: Deserializer<'de>,
{
    let unit = u8::deserialize(deserializer)?;
    if unit <= 1 {
        Ok(unit)
    } else {
        Err(serde::de::Error::custom("block media unit must be 0 or 1"))
    }
}

fn port(value: u8) -> Result<UartPort> {
    match value {
        0 => Ok(UartPort::Uart0),
        1 => Ok(UartPort::Uart1),
        _ => Err(CliError::Assertion("UART input must target 0 or 1".into())),
    }
}

const fn default_max_ticks() -> u64 {
    DEFAULT_MAX_TICKS
}

#[cfg(test)]
mod tests {
    use minemu_core::MachineStatus;
    use minemu_image::SystemImage;
    use minemu_platform::{
        BOOT_INFO_PADDR, BOOT_ROM_BASE, BOOT_ROM_SIZE, BOOTSTRAP_ENTRY_PADDR, IMAGE_HEADER_SIZE,
        ImageHeader, KERNEL_SEGMENT_SIZE, KernelSegment, PhysicalAddress, PhysicalRange,
        VirtualAddress,
    };

    use super::{
        BlockMediaAssertion, HeadlessAssertion, HeadlessTest, RamPrefill, RunResult, RuntimeStart,
        SystemSpec, assert_result, block_media_outcome, evaluate, resolve_block_media_paths,
        runtime_config,
    };
    use crate::CliError;
    use minemu_runtime::{
        LifecycleState, RuntimeHandle, RuntimeInspection, RuntimeInspectionRequest,
    };

    fn wait_for_paused(runtime: &RuntimeHandle) {
        for _ in 0..500 {
            if runtime.status().lifecycle == LifecycleState::Paused {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("runtime did not pause");
    }

    fn result(output: &[u8]) -> RunResult {
        let status = |lifecycle| minemu_runtime::RuntimeStatus {
            lifecycle,
            machine: MachineStatus {
                ticks: 7,
                mmu_enabled: false,
                pending_interrupts: 0,
                systick_status: 0,
                block_status: 0,
                uart0_status: 0,
                uart1_status: 0,
            },
            last_stop: None,
            last_error: None,
        };
        RunResult {
            execution_status: status(LifecycleState::Paused),
            shutdown_status: status(LifecycleState::Stopped),
            uart0_output: output.to_vec(),
            uart1_output: Vec::new(),
            mmu: None,
            cpu_mode: Some(0x10),
            events: Vec::new(),
        }
    }

    #[test]
    fn assertions_cover_console_and_virtual_time() {
        assert_result(
            &result(b"ready"),
            &HeadlessAssertion {
                uart0_contains: Some("ready".into()),
                ticks_at_least: Some(7),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(
            assert_result(
                &result(b"ready"),
                &HeadlessAssertion {
                    uart0_contains: Some("missing".into()),
                    ..Default::default()
                },
            ),
            Err(CliError::Assertion(_))
        ));
    }

    #[test]
    fn assertions_compare_the_paused_a32_cpu_mode() {
        let assertion: HeadlessAssertion = toml::from_str("cpu_mode = 'user'\n").unwrap();
        assert_result(&result(b""), &assertion).unwrap();

        let mut supervisor = result(b"");
        supervisor.cpu_mode = Some(0x13);
        assert!(matches!(
            assert_result(&supervisor, &assertion),
            Err(CliError::Assertion(message)) if message.contains("cpu_mode: expected User mode")
        ));
    }

    #[test]
    fn assertions_distinguish_lifecycle_snapshots_and_fail_runtime_errors() {
        let assertion: HeadlessAssertion =
            toml::from_str("execution_lifecycle = 'paused'\nshutdown_lifecycle = 'stopped'\n")
                .unwrap();
        assert_result(&result(b""), &assertion).unwrap();

        let mut failed = result(b"");
        failed.execution_status.lifecycle = LifecycleState::Failed;
        failed.execution_status.last_error = Some("backend stopped".into());
        assert!(matches!(
            assert_result(&failed, &assertion),
            Err(CliError::RuntimeFailed(message)) if message.contains("backend stopped")
        ));
    }

    #[test]
    fn block_media_region_assertions_cover_success_out_of_range_and_mismatch() {
        let expected = BlockMediaAssertion {
            unit: 0,
            offset: 2,
            bytes: vec![0x22, 0x33],
        };
        let media = [0x00, 0x11, 0x22, 0x33];
        assert!(block_media_outcome(&media, &expected, std::path::Path::new("disk.img")).passed);

        let out_of_range = BlockMediaAssertion {
            unit: 1,
            offset: 3,
            bytes: vec![0x33, 0x44],
        };
        let outcome = block_media_outcome(&media, &out_of_range, std::path::Path::new("swap.img"));
        assert!(!outcome.passed);
        let description = outcome.describe();
        assert!(
            description.contains("out of range")
                && description.contains("unit 1")
                && description.contains("swap.img")
        );

        let mismatch = BlockMediaAssertion {
            unit: 0,
            offset: 2,
            bytes: vec![0xaa, 0xbb],
        };
        let outcome = block_media_outcome(&media, &mismatch, std::path::Path::new("disk.img"));
        assert!(!outcome.passed && outcome.actual.as_deref() == Some("[34, 51]"));
    }

    #[test]
    fn every_assertion_is_evaluated_and_reported() {
        let assertion: HeadlessAssertion = toml::from_str(
            "uart0_contains = 'missing'\nuart0_equals = 'ready'\n\
             uart0_not_contains = ['rea', 'panic']\nticks_at_least = 99\n\
             trace_contains = [2, 3]\n",
        )
        .unwrap();
        let mut run = result(b"ready");
        run.events = [1, 2, 9, 3]
            .into_iter()
            .map(|value| {
                minemu_platform::ObservableEvent::Trace(minemu_platform::TraceInspectionEvent {
                    tick: 0,
                    value,
                })
            })
            .collect();
        let outcomes = evaluate(&run, &assertion);
        let summary = outcomes
            .iter()
            .map(|outcome| (outcome.name.as_str(), outcome.passed))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                ("uart0_contains", false),
                ("uart0_equals", true),
                ("uart0_not_contains", false),
                ("uart0_not_contains", true),
                ("ticks_at_least", false),
                ("trace_contains", true),
            ]
        );

        let out_of_order: HeadlessAssertion = toml::from_str("trace_contains = [3, 2]\n").unwrap();
        assert!(!evaluate(&run, &out_of_order)[0].passed);
    }

    #[test]
    fn headless_manifest_accepts_media_regions_and_positive_instruction_batch() {
        let test: HeadlessTest = toml::from_str(
            r#"
image = "system.img"
boot_rom = "boot.bin"
block_media = "working-disk.img"
instruction_batch = 1

[[ram_prefill]]
address = 0x40030000
length = 128
value = 165

[[assert.block_media]]
offset = 512
bytes = [0xde, 0xad, 0xbe, 0xef]
"#,
        )
        .unwrap();

        assert_eq!(
            test.block_media.unwrap(),
            std::path::PathBuf::from("working-disk.img")
        );
        assert_eq!(test.instruction_batch.unwrap().get(), 1);
        assert_eq!(test.ram_prefill.len(), 1);
        assert_eq!(test.ram_prefill[0].value, 165);
        assert_eq!(test.assert.block_media.len(), 1);
        assert_eq!(test.assert.block_media[0].unit, 0);
        assert_eq!(test.assert.block_media[0].offset, 512);
        assert!(test.assert.has_expectations());

        let explicit: HeadlessTest = toml::from_str(
            "image='system.img'\nboot_rom='boot.bin'\nblock0_media='disk.img'\nblock1_media='swap.img'\n[assert]\nticks_at_least=1\n",
        )
        .unwrap();
        assert_eq!(
            resolve_block_media_paths(&explicit, std::path::Path::new("case")).unwrap(),
            [
                Some(std::path::PathBuf::from("case/disk.img")),
                Some(std::path::PathBuf::from("case/swap.img")),
            ]
        );
        let conflict: HeadlessTest = toml::from_str(
            "image='system.img'\nboot_rom='boot.bin'\nblock_media='disk.img'\nblock0_media='other.img'\n[assert]\nticks_at_least=1\n",
        )
        .unwrap();
        assert!(matches!(
            resolve_block_media_paths(&conflict, std::path::Path::new("case")),
            Err(CliError::Assertion(message)) if message.contains("cannot be used together")
        ));

        assert!(
            toml::from_str::<HeadlessTest>(
                r#"
image = "system.img"
boot_rom = "boot.bin"
instruction_batch = 0
"#,
            )
            .is_err()
        );
        assert!(toml::from_str::<HeadlessTest>(
            "image='system.img'\nboot_rom='boot.bin'\n[assert]\n[[assert.block_media]]\nunit=2\noffset=0\nbytes=[]\n"
        )
        .is_err());
        let empty: HeadlessTest =
            toml::from_str("image = 'system.img'\nboot_rom = 'boot.bin'\n[assert]\n").unwrap();
        assert!(!empty.assert.has_expectations());
        assert!(
            toml::from_str::<HeadlessTest>(
                "image = 'system.img'\nboot_rom = 'boot.bin'\n[[inputs]]\nat_tick = 1\nuart = 0\ndata = 'x'\nwhen = 'late'\n[assert]\nticks_at_least = 1\n"
            )
            .is_err()
        );
        assert!(
            toml::from_str::<HeadlessTest>(
                r#"
image = "system.img"
boot_rom = "boot.bin"

[assert]
block_media_bytes = []
"#,
            )
            .is_err()
        );
    }

    #[test]
    fn runtime_config_applies_instruction_batch_override() {
        let config = runtime_config(
            &test_boot_rom(),
            &boot_test_image(),
            SystemSpec {
                image: std::path::Path::new("system.img"),
                boot_rom: std::path::Path::new("boot.bin"),
                block_media: [None, None],
                instruction_batch: std::num::NonZeroUsize::new(7),
            },
            &[RamPrefill {
                address: 0x4003_0000,
                length: 4,
                value: 0xa5,
            }],
            RuntimeStart::RunningUntil {
                deadline: 99,
                inputs: &[],
            },
        )
        .unwrap();

        assert_eq!(config.instruction_batch, 7);
        assert_eq!(config.initial_ram_writes.len(), 1);
        assert_eq!(config.initial_ram_writes[0].1, [0xa5; 4]);
        assert_eq!(config.execution_deadline, Some(99));
    }

    #[test]
    fn image_reset_returns_to_boot_rom_with_clear_ram() {
        let boot_rom = test_boot_rom();
        let config = runtime_config(
            &boot_rom,
            &boot_test_image(),
            SystemSpec {
                image: std::path::Path::new("system.img"),
                boot_rom: std::path::Path::new("boot.bin"),
                block_media: [None, None],
                instruction_batch: None,
            },
            &[],
            RuntimeStart::Paused,
        )
        .unwrap();
        assert_eq!(config.entry, BOOT_ROM_BASE);
        assert_eq!(config.instruction_batch, 1024);
        assert!(config.initial_ram_writes.is_empty());
        let runtime = RuntimeHandle::spawn(config).unwrap();
        runtime.resume().unwrap();
        runtime.pause().unwrap();
        wait_for_paused(&runtime);
        runtime.reset().unwrap();

        let RuntimeInspection::Execution(execution) = runtime
            .request_inspection(RuntimeInspectionRequest::Execution {
                address: None,
                before: 0,
                after: 4,
            })
            .unwrap()
            .recv()
            .unwrap()
            .unwrap()
        else {
            panic!("execution request has a fixed response type");
        };
        assert_eq!(execution.registers[15], BOOT_ROM_BASE);

        let RuntimeInspection::LiveMemory(_, bytes) = runtime
            .request_inspection(RuntimeInspectionRequest::LiveMemory(
                PhysicalRange::new(PhysicalAddress::new(BOOT_ROM_BASE), 4).unwrap(),
            ))
            .unwrap()
            .recv()
            .unwrap()
            .unwrap()
        else {
            panic!("live-memory request has a fixed response type");
        };
        assert_eq!(bytes, [0xfe, 0xff, 0xff, 0xea]);

        let RuntimeInspection::LiveMemory(_, bytes) = runtime
            .request_inspection(RuntimeInspectionRequest::LiveMemory(
                PhysicalRange::new(PhysicalAddress::new(BOOTSTRAP_ENTRY_PADDR), 8).unwrap(),
            ))
            .unwrap()
            .recv()
            .unwrap()
            .unwrap()
        else {
            panic!("live-memory request has a fixed response type");
        };
        assert_eq!(bytes, [0; 8]);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn reports_every_outcome_as_json_and_records_setup_errors() {
        let dir = std::env::temp_dir().join(format!("minemu-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("boot.bin"), test_boot_rom()).unwrap();
        std::fs::write(dir.join("system.img"), boot_test_image().bytes()).unwrap();
        let manifest = dir.join("test.toml");
        std::fs::write(
            &manifest,
            "image = 'system.img'\nboot_rom = 'boot.bin'\nmax_ticks = 50\n\
             [assert]\nticks_at_least = 50\nuart0_contains = 'hello'\n",
        )
        .unwrap();

        let report = super::run_test(&manifest);
        assert_eq!(report.error, None);
        assert!(!report.passed);
        assert_eq!(report.ticks, Some(50));
        assert_eq!(report.execution_lifecycle.as_deref(), Some("paused"));
        let failures = report
            .failures()
            .map(|outcome| outcome.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(failures, ["uart0_contains"]);

        let json = serde_json::to_value(&report).unwrap();
        let keys = json
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "assertions",
                "error",
                "execution_lifecycle",
                "manifest",
                "passed",
                "shutdown_lifecycle",
                "ticks",
                "trace",
                "uart0",
                "uart1",
            ]
        );
        assert_eq!(
            json["assertions"][0],
            serde_json::json!({
                "name": "uart0_contains",
                "passed": false,
                "expected": "UART0 output containing \"hello\"",
                "actual": "UART0 output without it",
            })
        );
        assert_eq!(
            json["assertions"][1],
            serde_json::json!({
                "name": "ticks_at_least",
                "passed": true,
                "expected": "at least 50 ticks",
                "actual": null,
            })
        );

        let missing = super::run_test(dir.join("missing.toml"));
        assert!(!missing.passed && missing.assertions.is_empty());
        assert!(missing.error.unwrap().contains("missing.toml"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_boot_rom() -> Vec<u8> {
        let mut bytes = vec![0; BOOT_ROM_SIZE as usize];
        bytes[..4].copy_from_slice(&[0xfe, 0xff, 0xff, 0xea]); // b .
        bytes
    }

    fn boot_test_image() -> SystemImage {
        const BOOTSTRAP: [u8; 4] = [0xfe, 0xff, 0xff, 0xea]; // b .
        const HIGH_ENTRY: [u8; 4] = [0xfe, 0xff, 0xff, 0xea]; // b .
        let table_size = 2 * KERNEL_SEGMENT_SIZE;
        let data_offset = IMAGE_HEADER_SIZE + table_size;
        let image_size = data_offset + BOOTSTRAP.len() + HIGH_ENTRY.len();
        let header = ImageHeader {
            image_size: image_size as u32,
            kernel_segment_table_offset: IMAGE_HEADER_SIZE as u32,
            kernel_segment_count: 2,
            module_table_offset: data_offset as u32,
            module_count: 0,
            bootstrap_entry_paddr: PhysicalAddress::new(BOOTSTRAP_ENTRY_PADDR),
            kernel_entry_vaddr: VirtualAddress::new(0xc000_9000),
            boot_info_paddr: PhysicalAddress::new(BOOT_INFO_PADDR),
        };
        let segments = [
            KernelSegment {
                data_offset: data_offset as u32,
                physical_address: PhysicalAddress::new(BOOTSTRAP_ENTRY_PADDR),
                virtual_address: VirtualAddress::new(BOOTSTRAP_ENTRY_PADDR),
                file_size: BOOTSTRAP.len() as u32,
                memory_size: 8,
                flags: 0x5,
            },
            KernelSegment {
                data_offset: (data_offset + BOOTSTRAP.len()) as u32,
                physical_address: PhysicalAddress::new(0x4000_9000),
                virtual_address: VirtualAddress::new(0xc000_9000),
                file_size: HIGH_ENTRY.len() as u32,
                memory_size: HIGH_ENTRY.len() as u32,
                flags: 0x5,
            },
        ];
        let mut bytes = vec![0; image_size];
        bytes[..IMAGE_HEADER_SIZE].copy_from_slice(&header.encode().unwrap());
        for (index, segment) in segments.into_iter().enumerate() {
            let offset = IMAGE_HEADER_SIZE + index * KERNEL_SEGMENT_SIZE;
            bytes[offset..offset + KERNEL_SEGMENT_SIZE].copy_from_slice(&segment.encode().unwrap());
        }
        bytes[data_offset..data_offset + BOOTSTRAP.len()].copy_from_slice(&BOOTSTRAP);
        bytes[data_offset + BOOTSTRAP.len()..].copy_from_slice(&HIGH_ENTRY);
        SystemImage::parse(&bytes).unwrap()
    }
}
