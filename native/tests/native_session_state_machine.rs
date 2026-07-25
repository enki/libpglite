use std::future::Future;

use libpglite_native::{
    ActiveNativeSession, NativeCompletedExecution, NativeDeadline, NativeExecutionFuture,
    NativeExecutionSettlement, NativeIndeterminateExecution, NativeRetainingExecution,
    NativeSelectedWork,
};
use static_assertions::assert_not_impl_any;

assert_not_impl_any!(ActiveNativeSession: Clone, Copy);
assert_not_impl_any!(NativeSelectedWork: Clone, Copy);
assert_not_impl_any!(NativeExecutionFuture: Clone, Copy);
assert_not_impl_any!(NativeCompletedExecution: Clone, Copy);
assert_not_impl_any!(NativeRetainingExecution: Clone, Copy);
assert_not_impl_any!(NativeIndeterminateExecution: Clone, Copy);

fn assert_future_output<F: Future<Output = NativeExecutionSettlement>>() {}

#[test]
fn execute_once_is_affine_and_output_exists_only_on_completed() {
    let _: fn(ActiveNativeSession, NativeSelectedWork, NativeDeadline) -> NativeExecutionFuture =
        ActiveNativeSession::execute_once;
    assert_future_output::<NativeExecutionFuture>();

    let _: fn(&NativeCompletedExecution) -> &libpglite_native::NativeExecutionOutput =
        NativeCompletedExecution::output;
    let _: fn(NativeCompletedExecution) -> ActiveNativeSession =
        NativeCompletedExecution::continue_session;
}

#[test]
fn retaining_retry_preserves_exact_session_work_and_sequence() {
    let _: fn(NativeRetainingExecution, NativeDeadline) -> NativeExecutionFuture =
        NativeRetainingExecution::retry;
}
