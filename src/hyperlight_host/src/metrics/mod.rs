// SPDX-License-Identifier: Apache-2.0
// Copyright 2025 The Hyperlight Authors.

use std::time::Instant;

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

// Histogram metric that measures the duration of sandbox lifecycle operations, by operation.
// `record_lifecycle_duration` repeats this name as a literal. This static is for tests.
#[cfg(test)]
pub(crate) static METRIC_SANDBOX_LIFECYCLE_DURATION: &str = "sandbox_lifecycle_duration_seconds";

/// The `op` label of `sandbox_lifecycle_duration_seconds`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LifecycleOp {
    /// `UninitializedSandbox::new`: load the guest binary and lay out its memory.
    Create,
    /// `UninitializedSandbox::evolve`: create the VM and run guest initialization.
    Evolve,
    /// Create a sandbox from a snapshot, including `Sandbox::recreate`.
    FromSnapshot,
    /// Capture a snapshot. Returning the cached snapshot is not timed.
    Snapshot,
    /// Restore a snapshot.
    Restore,
    /// Drop a sandbox, which frees its memory and VM.
    Drop,
}

/// Records how long `op` took since `start`.
///
/// Each label is a literal so the metrics macros build their keys at compile time.
pub(crate) fn record_lifecycle_duration(op: LifecycleOp, start: Instant) {
    let duration = start.elapsed();
    macro_rules! record {
        ($op:literal) => {
            metrics::histogram!("sandbox_lifecycle_duration_seconds", "op" => $op).record(duration)
        };
    }
    match op {
        LifecycleOp::Create => record!("create"),
        LifecycleOp::Evolve => record!("evolve"),
        LifecycleOp::FromSnapshot => record!("from_snapshot"),
        LifecycleOp::Snapshot => record!("snapshot"),
        LifecycleOp::Restore => record!("restore"),
        LifecycleOp::Drop => record!("drop"),
    }
}

/// Runs `f` and records its duration as `op` if it succeeds.
pub(crate) fn time_lifecycle_op<T, E>(
    op: LifecycleOp,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let start = Instant::now();
    let result = f();
    if result.is_ok() {
        record_lifecycle_duration(op, start);
    }
    result
}

/// Times the drop of a [`Sandbox`](crate::Sandbox).
///
/// `Sandbox::drop` calls [`Self::start`]. Struct fields drop in declaration
/// order after that, so this must be the last field of `Sandbox`. Its own drop
/// then records the time to drop all the other fields.
#[derive(Debug, Default)]
pub(crate) struct DropTimer(Option<Instant>);

impl DropTimer {
    pub(crate) fn start(&mut self) {
        self.0 = Some(Instant::now());
    }
}

impl Drop for DropTimer {
    fn drop(&mut self) {
        if let Some(start) = self.0 {
            record_lifecycle_duration(LifecycleOp::Drop, start);
        }
    }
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
    use std::sync::Arc;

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

        // Building the sandbox recorded its create and evolve durations
        snapshot.retain(|key, _| key.key().name() != METRIC_SANDBOX_LIFECYCLE_DURATION);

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

    #[test]
    fn test_sandbox_lifecycle_metrics() {
        use std::time::Duration;

        use metrics::Label;
        use metrics_util::debugging::DebugValue;

        const SLOW_DROP: Duration = Duration::from_millis(50);

        /// Sleeps when dropped, so the sandbox that owns it is slow to drop.
        struct SlowDrop;
        impl Drop for SlowDrop {
            fn drop(&mut self) {
                std::thread::sleep(SLOW_DROP);
            }
        }

        // A snapshot that needs a host function the timed sandbox lacks,
        // taken before the recorder is installed
        let incompatible = {
            let mut other = SandboxBuilder::from_file(simple_guest_as_pathbuf())
                .build()
                .unwrap();
            other.register_host_function("Missing", || Ok(())).unwrap();
            other.snapshot().unwrap()
        };

        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let snapshot = with_local_recorder(&recorder, || {
            // create and evolve
            let mut sbox = SandboxBuilder::from_file(simple_guest_as_pathbuf())
                .build()
                .unwrap();
            let slow = SlowDrop;
            sbox.register_host_function("SlowDrop", move || {
                let _ = &slow;
                Ok(())
            })
            .unwrap();

            // One capture. The second call returns the cached snapshot.
            let snapshot = sbox.snapshot().unwrap();
            assert!(Arc::ptr_eq(&snapshot, &sbox.snapshot().unwrap()));

            // A failed restore is not timed
            let result = sbox.restore(incompatible);
            assert!(matches!(
                result,
                Err(HyperlightError::SnapshotHostFunctionMismatch { .. })
            ));

            sbox.call::<i32>("AddToStatic", 1i32).unwrap();
            sbox.restore(snapshot.clone()).unwrap();

            // A poisoned sandbox is timed when it drops
            let result = sbox.call::<()>("guest_panic", "boom".to_string());
            assert!(matches!(result, Err(HyperlightError::GuestAborted(..))));
            assert!(sbox.status().is_poisoned());

            // from_snapshot, and its drop
            let clone = SandboxBuilder::from_snapshot(snapshot.clone())
                .host_functions({
                    let mut funcs = crate::HostFunctions::default();
                    funcs.register_host_function("SlowDrop", || Ok(())).unwrap();
                    funcs
                })
                .build()
                .unwrap();
            drop(clone);

            // recreate builds from the snapshot and drops the old VM
            sbox.recreate(snapshot).unwrap();
            drop(sbox);

            snapshotter.snapshot()
        });
        let snapshot = snapshot.into_hashmap();

        let samples = |op: &'static str| -> Vec<f64> {
            let key = CompositeKey::new(
                metrics_util::MetricKind::Histogram,
                Key::from_parts(
                    METRIC_SANDBOX_LIFECYCLE_DURATION,
                    vec![Label::new("op", op)],
                ),
            );
            match snapshot.get(&key) {
                Some((_, _, DebugValue::Histogram(samples))) => {
                    samples.iter().map(|sample| sample.into_inner()).collect()
                }
                Some(other) => panic!("{op} is not a histogram: {other:?}"),
                None => Vec::new(),
            }
        };

        assert_eq!(samples("create").len(), 1);
        assert_eq!(samples("evolve").len(), 1);
        assert_eq!(samples("snapshot").len(), 1);
        assert_eq!(samples("restore").len(), 1);
        // The clone and `recreate`
        assert_eq!(samples("from_snapshot").len(), 2);
        // The clone, the sandbox `recreate` replaced, and the recreated sandbox
        let drops = samples("drop");
        assert_eq!(drops.len(), 3, "{drops:?}");
        for sample in samples("create")
            .into_iter()
            .chain(samples("evolve"))
            .chain(samples("snapshot"))
            .chain(samples("restore"))
            .chain(samples("from_snapshot"))
            .chain(drops.iter().copied())
        {
            assert!(sample > 0.0);
        }

        // The drop time covers the sandbox's fields. `recreate` shares the host
        // functions with the recreated sandbox, so its drop drops `SlowDrop`.
        let slowest = drops.iter().copied().fold(0.0, f64::max);
        assert!(slowest >= SLOW_DROP.as_secs_f64(), "{drops:?}");

        let series = snapshot
            .keys()
            .filter(|key| key.key().name() == METRIC_SANDBOX_LIFECYCLE_DURATION)
            .count();
        assert_eq!(series, 6);
    }
}
