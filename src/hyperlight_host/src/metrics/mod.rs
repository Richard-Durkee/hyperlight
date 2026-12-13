// SPDX-License-Identifier: Apache-2.0
// Copyright 2025 The Hyperlight Authors.

use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;

use crate::HyperlightError;
use crate::sandbox::SandboxStatus;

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

// The sandbox failure metrics. The functions below repeat these names as literals.
// These statics are for tests.

// Counter metric that counts failed operations that left the sandbox poisoned, by reason
#[cfg(test)]
pub(crate) static METRIC_SANDBOX_POISONED: &str = "sandbox_poisoned_total";
// Counter metric that counts failed operations that left the sandbox unrecoverable, by reason
#[cfg(test)]
pub(crate) static METRIC_SANDBOX_UNRECOVERABLE: &str = "sandbox_unrecoverable_total";
// Counter metric that counts guest aborts, including panics and CPU exceptions, by error code
#[cfg(test)]
pub(crate) static METRIC_GUEST_ABORTS: &str = "guest_aborts_total";
// Counter metric that counts operations rejected because the sandbox was not ready, by status
#[cfg(test)]
pub(crate) static METRIC_SANDBOX_REJECTED_OPERATIONS: &str = "sandbox_rejected_operations_total";

/// The `reason` label of `sandbox_poisoned_total` and `sandbox_unrecoverable_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SandboxFailureReason {
    /// The guest aborted, panicked or hit a CPU exception.
    GuestAbort,
    /// The guest accessed memory that is unmapped or that it lacks permission for.
    MemoryViolation,
    /// The host cancelled the guest, for example with `InterruptHandle::kill`.
    Cancelled,
    /// The virtqueue transport between host and guest failed.
    Transport,
    /// The hypervisor failed to run the vCPU.
    VcpuError,
    /// The vCPU exited for a reason Hyperlight does not handle.
    UnexpectedExit,
    /// Any other guest execution failure.
    Other,
    /// Snapshot capture failed after it began changing the sandbox.
    Snapshot,
    /// Restore failed after it began changing the sandbox.
    Restore,
}

impl SandboxFailureReason {
    fn label(self) -> &'static str {
        match self {
            Self::GuestAbort => "guest_abort",
            Self::MemoryViolation => "memory_violation",
            Self::Cancelled => "cancelled",
            Self::Transport => "transport",
            Self::VcpuError => "vcpu_error",
            Self::UnexpectedExit => "unexpected_exit",
            Self::Other => "other",
            Self::Snapshot => "snapshot",
            Self::Restore => "restore",
        }
    }

    /// Classifies an error that ended guest execution.
    pub(crate) fn from_guest_execution_error(error: &HyperlightError) -> Self {
        use crate::hypervisor::hyperlight_vm::{
            DispatchGuestCallError, HandleIoError, HyperlightVmError, RunVmError,
        };
        use crate::sandbox::outb::HandleOutbError;

        match error {
            HyperlightError::GuestAborted(..) => Self::GuestAbort,
            HyperlightError::MemoryAccessViolation(..)
            | HyperlightError::ExecutionAccessViolation(_)
            | HyperlightError::HyperlightVmError(HyperlightVmError::DispatchGuestCall(
                DispatchGuestCallError::Run(
                    RunVmError::MmioReadUnmapped(_) | RunVmError::MmioWriteUnmapped(_),
                ),
            )) => Self::MemoryViolation,
            HyperlightError::ExecutionCanceledByHost() => Self::Cancelled,
            HyperlightError::TransportError(_)
            | HyperlightError::HyperlightVmError(HyperlightVmError::DispatchGuestCall(
                DispatchGuestCallError::Run(RunVmError::HandleIo(HandleIoError::Outb(
                    HandleOutbError::ReadHostFunctionCall(_)
                    | HandleOutbError::WriteHostFunctionResponse(_),
                ))),
            )) => Self::Transport,
            HyperlightError::HyperlightVmError(HyperlightVmError::DispatchGuestCall(
                DispatchGuestCallError::Run(RunVmError::RunVcpu(_)),
            )) => Self::VcpuError,
            HyperlightError::HyperlightVmError(HyperlightVmError::DispatchGuestCall(
                DispatchGuestCallError::Run(RunVmError::UnexpectedVmExit(_)),
            )) => Self::UnexpectedExit,
            _ => Self::Other,
        }
    }
}

/// Counts a failed operation that left the sandbox in `status`.
///
/// A ready status records nothing: the operation failed without changing the sandbox.
pub(crate) fn record_sandbox_failure(status: SandboxStatus, reason: SandboxFailureReason) {
    match status {
        SandboxStatus::Ready => {}
        SandboxStatus::Poisoned => {
            metrics::counter!("sandbox_poisoned_total", "reason" => reason.label()).increment(1);
        }
        SandboxStatus::Unrecoverable => {
            metrics::counter!("sandbox_unrecoverable_total", "reason" => reason.label())
                .increment(1);
        }
    }
}

/// Counts an operation rejected because the sandbox was in `status`.
pub(crate) fn record_rejected_operation(status: SandboxStatus) {
    let status = match status {
        SandboxStatus::Ready => return,
        SandboxStatus::Poisoned => "poisoned",
        SandboxStatus::Unrecoverable => "unrecoverable",
    };
    metrics::counter!("sandbox_rejected_operations_total", "status" => status).increment(1);
}

/// Counts a guest abort with the code the guest reported.
///
/// The guest chooses the code. Codes that are not an [`ErrorCode`] count as
/// [`ErrorCode::UnknownError`], which keeps the label values bounded.
pub(crate) fn record_guest_abort(code: u8) {
    let code = ErrorCode::from(code as u64) as u64;
    metrics::counter!("guest_aborts_total", "code" => code.to_string()).increment(1);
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

        // The cancellation poisoned the sandbox
        assert_eq!(
            counter_value(
                &snapshot,
                METRIC_SANDBOX_POISONED,
                &[("reason", "cancelled")]
            ),
            1
        );
        snapshot.retain(|key, _| key.key().name() != METRIC_SANDBOX_POISONED);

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

    type MetricsSnapshot = std::collections::HashMap<
        CompositeKey,
        (
            Option<metrics::Unit>,
            Option<metrics::SharedString>,
            metrics_util::debugging::DebugValue,
        ),
    >;

    /// The value of a counter, or 0 if it was never recorded.
    fn counter_value(
        snapshot: &MetricsSnapshot,
        name: &'static str,
        labels: &[(&'static str, &str)],
    ) -> u64 {
        let labels = labels
            .iter()
            .map(|(key, value)| metrics::Label::new(*key, value.to_string()))
            .collect::<Vec<_>>();
        let key = CompositeKey::new(
            metrics_util::MetricKind::Counter,
            Key::from_parts(name, labels),
        );
        match snapshot.get(&key) {
            Some((_, _, metrics_util::debugging::DebugValue::Counter(value))) => *value,
            Some(other) => panic!("{name} is not a counter: {other:?}"),
            None => 0,
        }
    }

    #[test]
    fn test_sandbox_failure_metrics() {
        use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;

        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let snapshot = with_local_recorder(&recorder, || {
            let mut sbox = SandboxBuilder::from_file(simple_guest_as_pathbuf())
                .build()
                .unwrap();
            let interrupt_handle = sbox.interrupt_handle();
            sbox.register_host_function("CancelGuest", move || {
                interrupt_handle.kill();
                Ok(())
            })
            .unwrap();
            let ready = sbox.snapshot().unwrap();

            // A guest panic poisons the sandbox
            let result = sbox.call::<()>("guest_panic", "boom".to_string());
            assert!(matches!(result, Err(HyperlightError::GuestAborted(..))));

            // Operations on a poisoned sandbox are rejected
            let result = sbox.call::<i32>("GetStatic", ());
            assert!(matches!(result, Err(HyperlightError::PoisonedSandbox)));
            let result = sbox.snapshot();
            assert!(matches!(result, Err(HyperlightError::PoisonedSandbox)));
            sbox.restore(ready.clone()).unwrap();

            // An abort with an `ErrorCode`, and one with a code that is not
            for code in [ErrorCode::MallocFailed as i32, 200] {
                let result = sbox.call::<()>("GuestAbortWithCode", code);
                assert!(matches!(result, Err(HyperlightError::GuestAborted(..))));
                sbox.restore(ready.clone()).unwrap();
            }

            // A cancellation while the guest runs
            let result = sbox.call::<()>("CallHostThenSpin", "CancelGuest".to_string());
            assert!(matches!(
                result,
                Err(HyperlightError::ExecutionCanceledByHost())
            ));
            sbox.restore(ready.clone()).unwrap();

            // A guest error does not poison the sandbox
            let result = sbox.call::<i32>("AddToStaticAndFail", ());
            assert!(matches!(result, Err(HyperlightError::GuestError(..))));
            assert!(sbox.status().is_ready());

            snapshotter.snapshot()
        });
        let snapshot = snapshot.into_hashmap();

        let unknown = (ErrorCode::UnknownError as u64).to_string();
        let malloc_failed = (ErrorCode::MallocFailed as u64).to_string();
        // The panic and the abort with code 200
        assert_eq!(
            counter_value(&snapshot, METRIC_GUEST_ABORTS, &[("code", &unknown)]),
            2
        );
        assert_eq!(
            counter_value(&snapshot, METRIC_GUEST_ABORTS, &[("code", &malloc_failed)]),
            1
        );
        assert_eq!(
            counter_value(
                &snapshot,
                METRIC_SANDBOX_POISONED,
                &[("reason", "guest_abort")]
            ),
            3
        );
        assert_eq!(
            counter_value(
                &snapshot,
                METRIC_SANDBOX_POISONED,
                &[("reason", "cancelled")]
            ),
            1
        );
        assert_eq!(
            counter_value(
                &snapshot,
                METRIC_SANDBOX_REJECTED_OPERATIONS,
                &[("status", "poisoned")]
            ),
            2
        );

        // Nothing else was counted: no other reasons, and no unrecoverable sandbox
        let failure_metrics = [
            METRIC_GUEST_ABORTS,
            METRIC_SANDBOX_POISONED,
            METRIC_SANDBOX_UNRECOVERABLE,
            METRIC_SANDBOX_REJECTED_OPERATIONS,
        ];
        let series = snapshot
            .keys()
            .filter(|key| failure_metrics.contains(&key.key().name()))
            .count();
        assert_eq!(series, 5);
    }

    #[test]
    fn test_sandbox_failure_reason_classification() {
        use crate::hypervisor::hyperlight_vm::{
            DispatchGuestCallError, HyperlightVmError, RunVmError,
        };
        use crate::mem::memory_region::MemoryRegionFlags;

        let run = |error: RunVmError| {
            HyperlightError::HyperlightVmError(HyperlightVmError::DispatchGuestCall(
                DispatchGuestCallError::Run(error),
            ))
        };
        let cases = [
            (
                HyperlightError::GuestAborted(8, String::new()),
                SandboxFailureReason::GuestAbort,
            ),
            (
                HyperlightError::MemoryAccessViolation(
                    0x1000,
                    MemoryRegionFlags::WRITE,
                    MemoryRegionFlags::READ,
                ),
                SandboxFailureReason::MemoryViolation,
            ),
            (
                HyperlightError::ExecutionAccessViolation(0x1000),
                SandboxFailureReason::MemoryViolation,
            ),
            (
                run(RunVmError::MmioReadUnmapped(0x1000)),
                SandboxFailureReason::MemoryViolation,
            ),
            (
                run(RunVmError::MmioWriteUnmapped(0x1000)),
                SandboxFailureReason::MemoryViolation,
            ),
            (
                HyperlightError::ExecutionCanceledByHost(),
                SandboxFailureReason::Cancelled,
            ),
            (
                HyperlightError::TransportError(String::new()),
                SandboxFailureReason::Transport,
            ),
            (
                run(RunVmError::HandleIo(
                    crate::hypervisor::hyperlight_vm::HandleIoError::Outb(
                        crate::sandbox::outb::HandleOutbError::ReadHostFunctionCall(String::new()),
                    ),
                )),
                SandboxFailureReason::Transport,
            ),
            (
                run(RunVmError::UnexpectedVmExit(String::new())),
                SandboxFailureReason::UnexpectedExit,
            ),
            (
                run(RunVmError::RunVcpu(
                    crate::hypervisor::virtual_machine::RunVcpuError::ParseGpaAccessInfo,
                )),
                SandboxFailureReason::VcpuError,
            ),
            (
                HyperlightError::Error(String::new()),
                SandboxFailureReason::Other,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(
                SandboxFailureReason::from_guest_execution_error(&error),
                expected,
                "{error:?}"
            );
        }
    }
}
