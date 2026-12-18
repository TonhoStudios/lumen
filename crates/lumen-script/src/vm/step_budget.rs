//! Adaptive `SCRIPT_STEPS` execution budget policy and tracker.
//!
//! Disabled by default so fixed limits and strict test profiles remain unchanged.
//! When enabled, near-exhaustion checks compare verifiable forward progress against
//! CPU time, elapsed time, memory pressure, and absolute per-execution and
//! per-document ceilings before granting small step extensions.

use std::collections::HashSet;
use std::time::Instant;

use lumen_dom::NodeId;
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::BudgetCounter;

/// Maximum number of distinct DOM node IDs tracked per execution for progress checks.
const MAX_TRACKED_PROGRESS_NODES: usize = 4_096;

/// Predefined reason code recorded when an adaptive step budget grants an extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepBudgetGrantReason {
    ProgressAndHeadroom,
}

impl StepBudgetGrantReason {
    /// Returns a stable uppercase identifier for structured diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProgressAndHeadroom => "PROGRESS_AND_HEADROOM",
        }
    }
}

/// Predefined reason code recorded when an adaptive step budget stops granting extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepBudgetStopReason {
    /// Adaptive budgeting is disabled; fixed `max_script_steps` applies.
    FixedLimit,
    /// Per-execution absolute step ceiling reached.
    ExecutionCap,
    /// Shared per-document cumulative step ceiling reached.
    DocumentCap,
    /// No verifiable forward progress since the previous check.
    NoProgress,
    /// Script heap usage is at or above the configured pressure threshold.
    MemoryPressure,
    /// Accumulated CPU time budget exceeded.
    CpuBudget,
    /// Accumulated wall-clock elapsed time budget exceeded.
    ElapsedBudget,
    /// Device capacity scale reduced the next grant to zero steps.
    DeviceCapacity,
}

impl StepBudgetStopReason {
    /// Returns a stable uppercase identifier for structured diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FixedLimit => "FIXED_LIMIT",
            Self::ExecutionCap => "EXECUTION_CAP",
            Self::DocumentCap => "DOCUMENT_CAP",
            Self::NoProgress => "NO_PROGRESS",
            Self::MemoryPressure => "MEMORY_PRESSURE",
            Self::CpuBudget => "CPU_BUDGET",
            Self::ElapsedBudget => "ELAPSED_BUDGET",
            Self::DeviceCapacity => "DEVICE_CAPACITY",
        }
    }
}

/// Policy controlling adaptive `SCRIPT_STEPS` extensions for a [`crate::ScriptContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveStepPolicy {
    /// Whether adaptive extensions are enabled. Defaults to `false` (fixed limit).
    pub enabled: bool,
    /// Steps granted per approved extension batch before scaling by device capacity.
    pub grant_step_size: usize,
    /// Absolute maximum steps allowed in a single execution task.
    pub max_execution_steps: usize,
    /// Absolute maximum cumulative steps allowed across all tasks in a document.
    pub max_document_steps: usize,
    /// Remaining-step threshold at which an extension check is triggered.
    pub check_margin_steps: usize,
    /// Maximum accumulated execution CPU time (in milliseconds) for extensions.
    pub max_execution_cpu_ms: u64,
    /// Maximum accumulated execution elapsed time (in milliseconds) for extensions.
    pub max_execution_elapsed_ms: u64,
    /// Script heap usage percentage (`0..=100`) above which extensions are denied.
    pub max_heap_pressure_percent: u8,
    /// Device capacity scale (`0..=100`). May only reduce a grant, never raise caps.
    pub device_capacity_scale_percent: u8,
}

impl Default for AdaptiveStepPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            grant_step_size: 0,
            max_execution_steps: 0,
            max_document_steps: 0,
            check_margin_steps: 0,
            max_execution_cpu_ms: 250,
            max_execution_elapsed_ms: 500,
            max_heap_pressure_percent: 75,
            device_capacity_scale_percent: 100,
        }
    }
}

impl AdaptiveStepPolicy {
    /// Disabled policy that enforces the fixed `max_script_steps` limit.
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            grant_step_size: 0,
            max_execution_steps: 0,
            max_document_steps: 0,
            check_margin_steps: 0,
            max_execution_cpu_ms: 0,
            max_execution_elapsed_ms: 0,
            max_heap_pressure_percent: 75,
            device_capacity_scale_percent: 100,
        }
    }

    /// Builds a conservative experimental policy derived from an initial step budget.
    ///
    /// Keeps absolute ceilings finite and caps device scaling at `100%`.
    #[must_use]
    pub const fn experimental_from_initial(initial_steps: usize) -> Self {
        let quarter = initial_steps / 4;
        let grant_step_size = if quarter > 0 { quarter } else { 1 };
        let eighth = initial_steps / 8;
        let check_margin_steps = if eighth > 0 { eighth } else { 1 };
        Self {
            enabled: true,
            grant_step_size,
            max_execution_steps: initial_steps.saturating_mul(4),
            max_document_steps: initial_steps.saturating_mul(8),
            check_margin_steps,
            max_execution_cpu_ms: 250,
            max_execution_elapsed_ms: 500,
            max_heap_pressure_percent: 75,
            device_capacity_scale_percent: 100,
        }
    }

    /// Computes the scaled grant batch size. Scaling may only reduce the batch.
    #[must_use]
    pub fn scaled_grant_size(&self) -> usize {
        let scale = usize::from(self.device_capacity_scale_percent.min(100));
        self.grant_step_size.saturating_mul(scale) / 100
    }
}

/// Snapshot of runtime resource readings evaluated during an adaptive budget check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceSample {
    /// Accumulated CPU time in milliseconds for the current execution.
    pub cpu_ms: u64,
    /// Accumulated wall-clock elapsed time in milliseconds for the current execution.
    pub elapsed_ms: u64,
    /// Current live script heap usage in bytes.
    pub heap_used_bytes: usize,
    /// Configured script heap limit in bytes.
    pub heap_limit_bytes: usize,
}

impl ResourceSample {
    /// Returns `true` when heap usage reaches or exceeds `max_pressure_percent`.
    #[must_use]
    pub fn exceeds_memory_pressure(&self, max_pressure_percent: u8) -> bool {
        if self.heap_limit_bytes == 0 {
            return true;
        }
        let threshold = usize::from(max_pressure_percent.min(100));
        // Compare heap_used / heap_limit >= threshold / 100 without floating point.
        self.heap_used_bytes.saturating_mul(100) >= self.heap_limit_bytes.saturating_mul(threshold)
    }
}

/// Deterministic resource override used by local experiments and unit tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimulatedResourceReadings {
    /// Simulated CPU milliseconds consumed per `step_fuel` call (scaled by `1000` steps).
    pub cpu_ms_per_1k_steps: u64,
    /// Simulated elapsed milliseconds consumed per `1000` steps.
    pub elapsed_ms_per_1k_steps: u64,
    /// Optional fixed CPU time override in milliseconds.
    pub cpu_ms_override: Option<u64>,
    /// Optional fixed elapsed time override in milliseconds.
    pub elapsed_ms_override: Option<u64>,
    /// Optional fixed heap usage override in bytes.
    pub heap_used_bytes_override: Option<usize>,
    /// Optional fixed heap limit override in bytes.
    pub heap_limit_bytes_override: Option<usize>,
}

/// Summary record of a single granted step budget extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepBudgetExtension {
    pub previous_budget: usize,
    pub new_budget: usize,
    pub consumed_steps: usize,
    pub document_consumed_steps: usize,
    pub reason: StepBudgetGrantReason,
}

/// Read-only diagnostics snapshot for adaptive step budgeting on a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveStepStats {
    pub enabled: bool,
    pub document_used_steps: usize,
    pub extension_count: usize,
    pub total_granted_steps: usize,
    pub last_stop_reason: Option<StepBudgetStopReason>,
    pub last_extension: Option<StepBudgetExtension>,
}

/// Tracks document-level step usage, per-execution progress, and extension decisions.
#[derive(Debug, Clone)]
pub(super) struct AdaptiveStepTracker {
    policy: AdaptiveStepPolicy,
    document_used: usize,
    execution_started_at: Option<Instant>,
    seen_nodes: HashSet<NodeId>,
    last_checked_distinct_nodes: usize,
    explicit_progress_units: usize,
    last_checked_explicit_progress: usize,
    remaining_work_units: Option<usize>,
    last_checked_remaining_work: Option<usize>,
    extension_count: usize,
    total_granted_steps: usize,
    last_stop_reason: Option<StepBudgetStopReason>,
    last_extension: Option<StepBudgetExtension>,
    simulated: Option<SimulatedResourceReadings>,
    /// True when the active execution is internal (e.g. prelude) and should not
    /// consume or trigger the document's adaptive budget.
    bypass_active: bool,
}

impl Default for AdaptiveStepTracker {
    fn default() -> Self {
        Self::new(AdaptiveStepPolicy::disabled())
    }
}

impl AdaptiveStepTracker {
    #[must_use]
    pub(super) fn new(policy: AdaptiveStepPolicy) -> Self {
        Self {
            policy,
            document_used: 0,
            execution_started_at: None,
            seen_nodes: HashSet::new(),
            last_checked_distinct_nodes: 0,
            explicit_progress_units: 0,
            last_checked_explicit_progress: 0,
            remaining_work_units: None,
            last_checked_remaining_work: None,
            extension_count: 0,
            total_granted_steps: 0,
            last_stop_reason: if policy.enabled {
                None
            } else {
                Some(StepBudgetStopReason::FixedLimit)
            },
            last_extension: None,
            simulated: None,
            bypass_active: false,
        }
    }

    pub(super) fn set_policy(&mut self, policy: AdaptiveStepPolicy) {
        self.policy = policy;
        self.last_stop_reason = if policy.enabled {
            None
        } else {
            Some(StepBudgetStopReason::FixedLimit)
        };
    }

    #[must_use]
    pub(super) const fn policy(&self) -> AdaptiveStepPolicy {
        self.policy
    }

    pub(super) fn set_simulated_readings(&mut self, readings: Option<SimulatedResourceReadings>) {
        self.simulated = readings;
    }

    /// Marks the beginning of a top-level document execution task.
    pub(super) fn begin_execution(&mut self) {
        self.execution_started_at = Some(Instant::now());
        self.seen_nodes.clear();
        self.last_checked_distinct_nodes = 0;
        self.explicit_progress_units = 0;
        self.last_checked_explicit_progress = 0;
        self.last_checked_remaining_work = self.remaining_work_units;
        if self.policy.enabled {
            self.last_stop_reason = None;
        } else {
            self.last_stop_reason = Some(StepBudgetStopReason::FixedLimit);
        }
    }

    pub(super) fn set_bypass(&mut self, bypass: bool) {
        self.bypass_active = bypass;
    }

    /// Records a distinct DOM node created or modified during execution.
    ///
    /// Bounded to [`MAX_TRACKED_PROGRESS_NODES`] so progress tracking cannot exhaust memory.
    pub(super) fn record_distinct_node(&mut self, node_id: NodeId) {
        if self.policy.enabled && self.seen_nodes.len() < MAX_TRACKED_PROGRESS_NODES {
            self.seen_nodes.insert(node_id);
        }
    }

    /// Records explicit forward-progress units (e.g. completed logical batch items).
    pub(super) fn record_progress_units(&mut self, units: usize) {
        self.explicit_progress_units = self.explicit_progress_units.saturating_add(units);
    }

    /// Updates the known pending work count for progress verification.
    pub(super) fn set_remaining_work_units(&mut self, remaining: Option<usize>) {
        self.remaining_work_units = remaining;
    }

    /// Returns the initial budget for a new execution task, clamped to the document ceiling
    /// when adaptive budgeting is enabled.
    #[must_use]
    pub(super) fn initial_execution_budget(&self, configured_steps: usize) -> usize {
        if !self.policy.enabled {
            return configured_steps;
        }
        let doc_remaining = self
            .policy
            .max_document_steps
            .saturating_sub(self.document_used);
        let exec_cap = if self.policy.max_execution_steps > 0 {
            self.policy.max_execution_steps
        } else {
            configured_steps
        };
        configured_steps.min(exec_cap).min(doc_remaining)
    }

    /// Records one consumed step and evaluates whether to extend `fuel` when near exhaustion.
    pub(super) fn on_step(
        &mut self,
        fuel: &mut BudgetCounter,
        heap_used_bytes: usize,
        heap_limit_bytes: usize,
    ) {
        if self.bypass_active {
            return;
        }
        self.document_used = self.document_used.saturating_add(1);
        if !self.policy.enabled {
            self.last_stop_reason = Some(StepBudgetStopReason::FixedLimit);
            return;
        }

        let remaining = fuel.remaining();
        if remaining > self.policy.check_margin_steps {
            return;
        }

        let consumed = fuel.used();
        let sample = self.sample_resources(consumed, heap_used_bytes, heap_limit_bytes);
        match self.decide_extension(fuel.limit(), consumed, sample) {
            Ok(extension) => {
                fuel.extend_limit(extension.new_budget);
                self.extension_count = self.extension_count.saturating_add(1);
                self.total_granted_steps = self.total_granted_steps.saturating_add(
                    extension
                        .new_budget
                        .saturating_sub(extension.previous_budget),
                );
                self.last_extension = Some(extension);
                self.last_checked_distinct_nodes = self.seen_nodes.len();
                self.last_checked_explicit_progress = self.explicit_progress_units;
                self.last_checked_remaining_work = self.remaining_work_units;
                self.last_stop_reason = None;
                let _logged = record(
                    ErrorTier::Low,
                    Subsystem::Script,
                    "SCRIPT_STEP_BUDGET_EXTENDED",
                    format!(
                        "extended script step budget from {} to {} (consumed {}, document {}, reason {})",
                        extension.previous_budget,
                        extension.new_budget,
                        extension.consumed_steps,
                        extension.document_consumed_steps,
                        extension.reason.as_str()
                    ),
                );
            }
            Err(stop_reason) => {
                self.last_stop_reason = Some(stop_reason);
            }
        }
    }

    /// Returns the reason code string explaining the last stop decision.
    #[must_use]
    pub(super) fn stop_reason(&self) -> StepBudgetStopReason {
        self.last_stop_reason.unwrap_or(if self.policy.enabled {
            StepBudgetStopReason::ExecutionCap
        } else {
            StepBudgetStopReason::FixedLimit
        })
    }

    /// Returns a read-only summary of adaptive budgeting statistics.
    #[must_use]
    pub(super) fn stats(&self) -> AdaptiveStepStats {
        AdaptiveStepStats {
            enabled: self.policy.enabled,
            document_used_steps: self.document_used,
            extension_count: self.extension_count,
            total_granted_steps: self.total_granted_steps,
            last_stop_reason: self.last_stop_reason,
            last_extension: self.last_extension,
        }
    }

    fn sample_resources(
        &self,
        consumed_steps: usize,
        heap_used_bytes: usize,
        heap_limit_bytes: usize,
    ) -> ResourceSample {
        let wall_elapsed_ms = self.execution_started_at.map_or(0, |start| {
            u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
        });
        if let Some(sim) = self.simulated {
            let k_steps = u64::try_from(consumed_steps / 1_000).unwrap_or(u64::MAX);
            return ResourceSample {
                cpu_ms: sim
                    .cpu_ms_override
                    .unwrap_or_else(|| k_steps.saturating_mul(sim.cpu_ms_per_1k_steps)),
                elapsed_ms: sim
                    .elapsed_ms_override
                    .unwrap_or_else(|| k_steps.saturating_mul(sim.elapsed_ms_per_1k_steps)),
                heap_used_bytes: sim.heap_used_bytes_override.unwrap_or(heap_used_bytes),
                heap_limit_bytes: sim.heap_limit_bytes_override.unwrap_or(heap_limit_bytes),
            };
        }
        ResourceSample {
            cpu_ms: wall_elapsed_ms,
            elapsed_ms: wall_elapsed_ms,
            heap_used_bytes,
            heap_limit_bytes,
        }
    }

    fn has_verifiable_progress(&self) -> bool {
        let new_distinct_nodes = self.seen_nodes.len() > self.last_checked_distinct_nodes;
        let new_explicit_progress =
            self.explicit_progress_units > self.last_checked_explicit_progress;
        let remaining_decreased =
            match (self.last_checked_remaining_work, self.remaining_work_units) {
                (Some(before), Some(after)) => after < before,
                _ => false,
            };
        new_distinct_nodes || new_explicit_progress || remaining_decreased
    }

    fn decide_extension(
        &self,
        current_limit: usize,
        consumed_steps: usize,
        sample: ResourceSample,
    ) -> Result<StepBudgetExtension, StepBudgetStopReason> {
        let projected_document_used = self
            .document_used
            .saturating_add(current_limit.saturating_sub(consumed_steps));
        if current_limit >= self.policy.max_execution_steps {
            return Err(StepBudgetStopReason::ExecutionCap);
        }
        if self.document_used >= self.policy.max_document_steps
            || projected_document_used >= self.policy.max_document_steps
        {
            return Err(StepBudgetStopReason::DocumentCap);
        }
        if sample.cpu_ms >= self.policy.max_execution_cpu_ms {
            return Err(StepBudgetStopReason::CpuBudget);
        }
        if sample.elapsed_ms >= self.policy.max_execution_elapsed_ms {
            return Err(StepBudgetStopReason::ElapsedBudget);
        }
        if sample.exceeds_memory_pressure(self.policy.max_heap_pressure_percent) {
            return Err(StepBudgetStopReason::MemoryPressure);
        }
        if !self.has_verifiable_progress() {
            return Err(StepBudgetStopReason::NoProgress);
        }
        let scaled_grant = self.policy.scaled_grant_size();
        if scaled_grant == 0 {
            return Err(StepBudgetStopReason::DeviceCapacity);
        }

        let exec_headroom = self
            .policy
            .max_execution_steps
            .saturating_sub(current_limit);
        let doc_headroom = self.policy.max_document_steps.saturating_sub(
            self.document_used
                .saturating_add(current_limit.saturating_sub(consumed_steps)),
        );
        let grant = scaled_grant.min(exec_headroom).min(doc_headroom);
        if grant == 0 {
            let reason = if exec_headroom == 0 {
                StepBudgetStopReason::ExecutionCap
            } else {
                StepBudgetStopReason::DocumentCap
            };
            return Err(reason);
        }

        Ok(StepBudgetExtension {
            previous_budget: current_limit,
            new_budget: current_limit.saturating_add(grant),
            consumed_steps,
            document_consumed_steps: self.document_used,
            reason: StepBudgetGrantReason::ProgressAndHeadroom,
        })
    }
}
