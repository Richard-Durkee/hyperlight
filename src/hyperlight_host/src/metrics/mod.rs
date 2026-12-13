// SPDX-License-Identifier: Apache-2.0
// Copyright 2025 The Hyperlight Authors.

#[cfg(feature = "function_call_metrics")]
use std::time::{Duration, Instant};

use crate::hypervisor::virtual_machine::VmExit;

// Counter metric that counter number of times a guest error occurred
pub(crate) static METRIC_GUEST_ERROR: &str = "guest_errors_total";
pub(crate) static METRIC_GUEST_ERROR_LABEL_CODE: &str = "code";

// Counter metric that counts the number of times a guest function was called due to timing out
pub(crate) static METRIC_GUEST_CANCELLATION: &str = "guest_cancellations_total";

// Counter metric that counts the number of times a vCPU was erroneously kicked by a stale cancellation
// This can happen in two scenarios:
// 1. Linux: A signal from a previous guest call arrives late and interrupts a new call
// 2. Windows: WHvCancelRunVirtualProcessor is called right after vCPU exits but RUNNING_BIT is still true
pub(crate) static METRIC_ERRONEOUS_VCPU_KICKS: &str = "erroneous_vcpu_kicks_total";

// The vCPU exit metrics. `VmExitMetrics` repeats these names as literals so that its
// metric keys are static. These statics are for tests.

// Counter metric that counts vCPU exits by exit reason
#[cfg(test)]
pub(crate) static METRIC_VCPU_EXITS: &str = "vcpu_exits_total";
// Histogram metric that measures the time from vCPU entry until the vCPU exits, by exit reason
#[cfg(test)]
pub(crate) static METRIC_VCPU_RUN_DURATION: &str = "vcpu_run_duration_seconds";
// Histogram metric that measures the time the host spends handling a vCPU exit before it
// re-enters the vCPU or returns, by exit reason
#[cfg(test)]
pub(crate) static METRIC_VCPU_EXIT_HANDLING_DURATION: &str = "vcpu_exit_handling_duration_seconds";
// The label key of the vCPU exit metrics
#[cfg(test)]
pub(crate) static METRIC_VCPU_EXIT_LABEL_REASON: &str = "reason";

/// The reason label of the vCPU exit metrics.
///
/// Exits through an IO port are labeled by the port's
/// [`OutBAction`](hyperlight_common::outb::OutBAction).
#[derive(Debug, Clone, Copy)]
enum VmExitReason {
    Halt,
    IoVirtqNotify,
    IoDebugPrint,
    IoAbort,
    #[cfg(feature = "trace_guest")]
    IoTraceBatch,
    #[cfg(feature = "mem_profile")]
    IoTraceMemoryAlloc,
    #[cfg(feature = "mem_profile")]
    IoTraceMemoryFree,
    IoUnknown,
    MmioRead,
    MmioWrite,
    Cancelled,
    #[cfg(gdb)]
    Debug,
    Retry,
    Unknown,
}

impl VmExitReason {
    /// Classifies an IO port write.
    fn from_io_port(port: u16) -> Self {
        use hyperlight_common::outb::OutBAction;
        match OutBAction::try_from(port) {
            Ok(OutBAction::VirtqNotify) => Self::IoVirtqNotify,
            Ok(OutBAction::DebugPrint) => Self::IoDebugPrint,
            Ok(OutBAction::Abort) => Self::IoAbort,
            #[cfg(feature = "trace_guest")]
            Ok(OutBAction::TraceBatch) => Self::IoTraceBatch,
            #[cfg(feature = "mem_profile")]
            Ok(OutBAction::TraceMemoryAlloc) => Self::IoTraceMemoryAlloc,
            #[cfg(feature = "mem_profile")]
            Ok(OutBAction::TraceMemoryFree) => Self::IoTraceMemoryFree,
            Err(_) => Self::IoUnknown,
        }
    }
}

impl From<&VmExit> for VmExitReason {
    fn from(exit: &VmExit) -> Self {
        match exit {
            #[cfg(gdb)]
            VmExit::Debug { .. } => Self::Debug,
            VmExit::Halt() => Self::Halt,
            VmExit::IoOut(port, _) => Self::from_io_port(*port),
            VmExit::MmioRead(_) => Self::MmioRead,
            VmExit::MmioWrite(_) => Self::MmioWrite,
            VmExit::Cancelled() => Self::Cancelled,
            VmExit::Unknown(_) => Self::Unknown,
            VmExit::Retry() => Self::Retry,
        }
    }
}

/// Expands `$m!("label")` for the label of `$reason`.
///
/// Each label is a literal so the metrics macros build their labels at compile time.
macro_rules! vm_exit_reason_dispatch {
    ($reason:expr, $m:ident) => {
        match $reason {
            VmExitReason::Halt => $m!("halt"),
            VmExitReason::IoVirtqNotify => $m!("io_virtq_notify"),
            VmExitReason::IoDebugPrint => $m!("io_debug_print"),
            VmExitReason::IoAbort => $m!("io_abort"),
            #[cfg(feature = "trace_guest")]
            VmExitReason::IoTraceBatch => $m!("io_trace_batch"),
            #[cfg(feature = "mem_profile")]
            VmExitReason::IoTraceMemoryAlloc => $m!("io_trace_memory_alloc"),
            #[cfg(feature = "mem_profile")]
            VmExitReason::IoTraceMemoryFree => $m!("io_trace_memory_free"),
            VmExitReason::IoUnknown => $m!("io_unknown"),
            VmExitReason::MmioRead => $m!("mmio_read"),
            VmExitReason::MmioWrite => $m!("mmio_write"),
            VmExitReason::Cancelled => $m!("cancelled"),
            #[cfg(gdb)]
            VmExitReason::Debug => $m!("debug"),
            VmExitReason::Retry => $m!("retry"),
            VmExitReason::Unknown => $m!("unknown"),
        }
    };
}

/// Records the vCPU exits of one run of the vCPU loop.
///
/// Exits are always counted. With the `function_call_metrics` feature, the run
/// and handling times are also recorded. Timing is behind the feature because the
/// two clock reads per exit cost more than the counter when no recorder is
/// installed.
///
/// The metric names and the label key are literals so that the metrics macros
/// build their keys at compile time. They match the `METRIC_VCPU_*` statics.
#[derive(Default)]
pub(crate) struct VmExitMetrics {
    #[cfg(feature = "function_call_metrics")]
    timing: VmExitTiming,
}

impl VmExitMetrics {
    /// Call right before entering the vCPU.
    #[inline]
    pub(crate) fn entering(&mut self) {
        #[cfg(feature = "function_call_metrics")]
        self.timing.entering();
    }

    /// Call right after the vCPU run returns, with the exit if there was one.
    #[inline]
    pub(crate) fn exited(&mut self, exit: Option<&VmExit>) {
        #[cfg(feature = "function_call_metrics")]
        let exited_at = Instant::now();
        let Some(exit) = exit else {
            #[cfg(feature = "function_call_metrics")]
            {
                self.timing.entered_at = None;
                self.timing.emit_handled();
            }
            return;
        };
        let reason = VmExitReason::from(exit);
        macro_rules! count {
            ($label:literal) => {
                metrics::counter!("vcpu_exits_total", "reason" => $label).increment(1)
            };
        }
        vm_exit_reason_dispatch!(reason, count);
        #[cfg(feature = "function_call_metrics")]
        self.timing.exited(reason, exited_at);
    }

    /// Ends the handling of the last exit. Dropping does the same.
    pub(crate) fn finish(self) {}
}

/// The run and handling times of vCPU exits.
///
/// Dropping it emits the handling time of the last exit, which covers the run loop
/// returning, including early returns with an error.
#[cfg(feature = "function_call_metrics")]
#[derive(Default)]
struct VmExitTiming {
    entered_at: Option<Instant>,
    /// The last exit and when it happened, while the host handles it
    handling: Option<(VmExitReason, Instant)>,
    /// The last exit's handling time, emitted after the next vCPU run so that
    /// the recorder is not part of the run duration
    handled: Option<(VmExitReason, Duration)>,
}

#[cfg(feature = "function_call_metrics")]
impl VmExitTiming {
    fn entering(&mut self) {
        let now = Instant::now();
        self.entered_at = Some(now);
        self.handled = self
            .handling
            .take()
            .map(|(reason, exited_at)| (reason, now.saturating_duration_since(exited_at)));
    }

    fn emit_handled(&mut self) {
        if let Some((reason, duration)) = self.handled.take() {
            emit_vm_exit_handling(reason, duration);
        }
    }

    fn exited(&mut self, reason: VmExitReason, exited_at: Instant) {
        self.emit_handled();
        if let Some(entered_at) = self.entered_at.take() {
            let run_duration = exited_at.saturating_duration_since(entered_at);
            macro_rules! emit {
                ($label:literal) => {
                    metrics::histogram!("vcpu_run_duration_seconds", "reason" => $label)
                        .record(run_duration)
                };
            }
            vm_exit_reason_dispatch!(reason, emit);
        }
        self.handling = Some((reason, exited_at));
    }
}

#[cfg(feature = "function_call_metrics")]
impl Drop for VmExitTiming {
    fn drop(&mut self) {
        self.emit_handled();
        if let Some((reason, exited_at)) = self.handling.take() {
            emit_vm_exit_handling(reason, exited_at.elapsed());
        }
    }
}

#[cfg(feature = "function_call_metrics")]
fn emit_vm_exit_handling(reason: VmExitReason, duration: Duration) {
    macro_rules! emit {
        ($label:literal) => {
            metrics::histogram!("vcpu_exit_handling_duration_seconds", "reason" => $label)
                .record(duration)
        };
    }
    vm_exit_reason_dispatch!(reason, emit)
}

// Histogram metric that measures the duration of guest function calls
#[cfg(feature = "function_call_metrics")]
pub(crate) static METRIC_GUEST_FUNC_DURATION: &str = "guest_call_duration_seconds";

// Histogram metric that measures the duration of host function calls
#[cfg(feature = "function_call_metrics")]
pub(crate) static METRIC_HOST_FUNC_DURATION: &str = "host_call_duration_seconds";

/// If the the `function_call_metrics` feature is enabled, this function measures
/// the time it takes to execute the given closure, and will then emit a guest call metric
/// with the given function name.
///
/// If the feature is not enabled, the given closure is executed without any additional metrics being emitted,
/// and the result of the closure is returned directly.
pub(crate) fn maybe_time_and_emit_guest_call<T, F: FnOnce() -> T>(
    #[allow(unused_variables)] name: &str,
    f: F,
) -> T {
    cfg_if::cfg_if! {
        if #[cfg(feature = "function_call_metrics")] {
            use std::time::Instant;

            let start = Instant::now();
            let result = f();
            let duration = start.elapsed();

            static LABEL_GUEST_FUNC_NAME: &str = "function_name";
            metrics::histogram!(METRIC_GUEST_FUNC_DURATION, LABEL_GUEST_FUNC_NAME => name.to_string()).record(duration);
            result
        } else {
            f()
        }
    }
}

/// If the the `function_call_metrics` feature is enabled, this function measures
/// the time it takes to execute the given closure, and will then emit a host call metric
/// with the given function name.
///
/// If the feature is not enabled, the given closure is executed without any additional metrics being emitted,
/// and the result of the closure is returned directly.
pub(crate) fn maybe_time_and_emit_host_call<T, F: FnOnce() -> T>(
    #[allow(unused_variables)] name: &str,
    f: F,
) -> T {
    cfg_if::cfg_if! {
        if #[cfg(feature = "function_call_metrics")] {
            use std::time::Instant;

            let start = Instant::now();
            let result = f();
            let duration = start.elapsed();

            static LABEL_HOST_FUNC_NAME: &str = "function_name";
            metrics::histogram!(METRIC_HOST_FUNC_DURATION, LABEL_HOST_FUNC_NAME => name.to_string()).record(duration);
            result
        } else {
            f()
        }
    }
}

#[cfg(test)]
mod tests {
    use hyperlight_testing::simple_guest_as_pathbuf;
    use metrics::{Key, with_local_recorder};
    use metrics_util::CompositeKey;

    use super::*;
    use crate::func::Registerable;
    use crate::{HyperlightError, SandboxBuilder};

    #[test]
    fn test_metrics_are_emitted() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let snapshot = with_local_recorder(&recorder, || {
            let mut multi = SandboxBuilder::from_file(simple_guest_as_pathbuf())
                .build()
                .unwrap();

            multi
                .call::<i32>("PrintOutput", "Hello".to_string())
                .unwrap();

            let interrupt_handle = multi.interrupt_handle();
            multi
                .register_host_function("CancelGuest", move || {
                    // The VM observes this cancellation before re-entering the guest.
                    interrupt_handle.kill();
                    Ok(())
                })
                .unwrap();

            let result = multi.call::<()>("CallHostThenSpin", "CancelGuest".to_string());
            assert!(
                matches!(result, Err(HyperlightError::ExecutionCanceledByHost())),
                "Expected guest cancellation, got {result:?}"
            );

            snapshotter.snapshot()
        });

        // Convert snapshot into a hashmap for easier lookup
        let mut snapshot = snapshot.into_hashmap();

        // The host cancelled the guest before re-entering the vCPU, so no exit
        // was a cancellation
        let exits = check_vm_exit_metrics(&snapshot);
        assert_eq!(exits.get("cancelled").copied().unwrap_or(0), 0);
        // Initialization and `PrintOutput` halt
        assert_eq!(exits["halt"], 2);
        assert!(exits["io_virtq_notify"] >= 2);
        snapshot.retain(|key, _| !is_vm_exit_metric(key.key().name()));

        cfg_if::cfg_if! {
            if #[cfg(feature = "function_call_metrics")] {
                use metrics::Label;

                let expected_num_metrics = 5;

                // Verify that the histogram metrics are recorded correctly
                assert_eq!(snapshot.len(), expected_num_metrics);

                // 1. Guest call duration
                let histogram_key = CompositeKey::new(
                    metrics_util::MetricKind::Histogram,
                    Key::from_parts(
                        METRIC_GUEST_FUNC_DURATION,
                        vec![Label::new("function_name", "PrintOutput")],
                    ),
                );
                let histogram_value = &snapshot.get(&histogram_key).unwrap().2;
                assert!(
                    matches!(
                        histogram_value,
                        metrics_util::debugging::DebugValue::Histogram(histogram) if histogram.len() == 1
                    ),
                    "Histogram metric does not match expected value"
                );

                // 2. Guest cancellation
                let counter_key = CompositeKey::new(
                    metrics_util::MetricKind::Counter,
                    Key::from_name(METRIC_GUEST_CANCELLATION),
                );
                assert_eq!(
                    snapshot.get(&counter_key).unwrap().2,
                    metrics_util::debugging::DebugValue::Counter(1)
                );

                // 3. Guest call duration
                let histogram_key = CompositeKey::new(
                    metrics_util::MetricKind::Histogram,
                    Key::from_parts(
                        METRIC_GUEST_FUNC_DURATION,
                        vec![Label::new("function_name", "CallHostThenSpin")],
                    ),
                );
                let histogram_value = &snapshot.get(&histogram_key).unwrap().2;
                assert!(
                    matches!(
                        histogram_value,
                        metrics_util::debugging::DebugValue::Histogram(histogram) if histogram.len() == 1
                    ),
                    "Histogram metric does not match expected value"
                );

                for function_name in ["HostPrint", "CancelGuest"] {
                    let histogram_key = CompositeKey::new(
                        metrics_util::MetricKind::Histogram,
                        Key::from_parts(
                            METRIC_HOST_FUNC_DURATION,
                            vec![Label::new("function_name", function_name)],
                        ),
                    );
                    let histogram_value = &snapshot.get(&histogram_key).unwrap().2;
                    assert!(
                        matches!(
                            histogram_value,
                            metrics_util::debugging::DebugValue::Histogram(histogram) if histogram.len() == 1
                        ),
                        "Histogram metric does not match expected value for {function_name}"
                    );
                }
            } else {
                // Verify that the counter metrics are recorded correctly
                assert_eq!(snapshot.len(), 1);

                let counter_key = CompositeKey::new(
                    metrics_util::MetricKind::Counter,
                    Key::from_name(METRIC_GUEST_CANCELLATION),
                );
                assert_eq!(
                    snapshot.get(&counter_key).unwrap().2,
                    metrics_util::debugging::DebugValue::Counter(1)
                );
            }
        }
    }

    fn is_vm_exit_metric(name: &str) -> bool {
        [
            METRIC_VCPU_EXITS,
            METRIC_VCPU_RUN_DURATION,
            METRIC_VCPU_EXIT_HANDLING_DURATION,
        ]
        .contains(&name)
    }

    type SnapshotMap = std::collections::HashMap<
        CompositeKey,
        (
            Option<metrics::Unit>,
            Option<metrics::SharedString>,
            metrics_util::debugging::DebugValue,
        ),
    >;

    /// Returns the samples of a vCPU exit histogram.
    fn snapshot_histogram(snapshot: &SnapshotMap, name: &'static str, reason: &str) -> Vec<f64> {
        use metrics::Label;
        use metrics_util::MetricKind;
        use metrics_util::debugging::DebugValue;

        let key = CompositeKey::new(
            MetricKind::Histogram,
            Key::from_parts(
                name,
                vec![Label::new(
                    METRIC_VCPU_EXIT_LABEL_REASON,
                    reason.to_string(),
                )],
            ),
        );
        match snapshot.get(&key) {
            Some((_, _, DebugValue::Histogram(values))) => values.iter().map(|v| v.0).collect(),
            None => vec![],
            other => panic!("unexpected value for {name} {reason}: {other:?}"),
        }
    }

    /// Checks that every vCPU exit has one run duration and one handling
    /// duration, and returns the number of exits by reason.
    fn check_vm_exit_metrics(snapshot: &SnapshotMap) -> std::collections::HashMap<String, u64> {
        use metrics_util::MetricKind;
        use metrics_util::debugging::DebugValue;

        let histogram = |name, reason: &str| snapshot_histogram(snapshot, name, reason);

        let mut exits = std::collections::HashMap::new();
        for (key, (_, _, value)) in snapshot {
            if key.key().name() != METRIC_VCPU_EXITS {
                continue;
            }
            assert_eq!(key.kind(), MetricKind::Counter);
            let DebugValue::Counter(n) = value else {
                panic!("{METRIC_VCPU_EXITS} is not a counter");
            };
            let labels: Vec<_> = key.key().labels().collect();
            assert_eq!(labels.len(), 1);
            assert_eq!(labels[0].key(), METRIC_VCPU_EXIT_LABEL_REASON);
            let reason = labels[0].value();

            // Timing needs `function_call_metrics`
            let samples = if cfg!(feature = "function_call_metrics") {
                *n
            } else {
                0
            };
            let runs = histogram(METRIC_VCPU_RUN_DURATION, reason);
            assert_eq!(runs.len() as u64, samples, "run durations for {reason}");
            assert!(runs.iter().all(|d| *d > 0.0), "{reason}: {runs:?}");
            let handling = histogram(METRIC_VCPU_EXIT_HANDLING_DURATION, reason);
            assert_eq!(
                handling.len() as u64,
                samples,
                "handling durations for {reason}"
            );
            exits.insert(reason.to_string(), *n);
        }

        // Each reason has the counter, and with timing both histograms
        let exit_metrics = snapshot
            .keys()
            .filter(|k| is_vm_exit_metric(k.key().name()))
            .count();
        let per_reason = if cfg!(feature = "function_call_metrics") {
            3
        } else {
            1
        };
        assert_eq!(exit_metrics, per_reason * exits.len());
        exits
    }

    #[test]
    fn test_vm_exit_metrics() {
        const HOST_CALLS: u64 = 3;
        const HOST_FUNCTION_TIME: std::time::Duration = std::time::Duration::from_millis(50);

        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let snapshot = with_local_recorder(&recorder, || {
            let mut sbox = SandboxBuilder::from_file(simple_guest_as_pathbuf())
                .host_function("HostAdd", |a: i32, b: i32| {
                    std::thread::sleep(HOST_FUNCTION_TIME);
                    Ok(a + b)
                })
                .build()
                .unwrap();
            // Only count the exits of the calls below
            snapshotter.snapshot();
            for _ in 0..HOST_CALLS {
                assert_eq!(sbox.call::<i32>("Add", (1_i32, 41_i32)).unwrap(), 42);
            }
            // The abort exit returns from the run loop through an error
            let result = sbox.call::<()>("GuestAbortWithCode", 1_i32);
            assert!(
                matches!(result, Err(HyperlightError::GuestAborted(1, _))),
                "Expected guest abort, got {result:?}"
            );
            snapshotter.snapshot()
        })
        .into_hashmap();

        let exits = check_vm_exit_metrics(&snapshot);
        // Every call ends with a halt exit, and each host call needs a virtq notify exit
        assert_eq!(exits["halt"], HOST_CALLS);
        assert!(
            exits["io_virtq_notify"] >= HOST_CALLS,
            "expected at least {HOST_CALLS} virtq notify exits, got {exits:?}"
        );
        // The guest writes the abort code, then a terminator
        assert_eq!(exits["io_abort"], 2);

        if !cfg!(feature = "function_call_metrics") {
            return;
        }

        // The host function runs while the host handles the exit, not during the vCPU run
        let handling = snapshot_histogram(
            &snapshot,
            METRIC_VCPU_EXIT_HANDLING_DURATION,
            "io_virtq_notify",
        );
        let slow = handling
            .iter()
            .filter(|d| **d >= HOST_FUNCTION_TIME.as_secs_f64())
            .count();
        assert!(slow as u64 >= HOST_CALLS, "{handling:?}");
        let runs = snapshot_histogram(&snapshot, METRIC_VCPU_RUN_DURATION, "io_virtq_notify");
        assert!(
            runs.iter().sum::<f64>() < (HOST_CALLS as u32 * HOST_FUNCTION_TIME).as_secs_f64(),
            "{runs:?}"
        );
    }
}
