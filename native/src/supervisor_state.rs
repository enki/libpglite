#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProtocolFault {
    ForeignGeneration,
    StaleSequence,
    SkippedSequence,
    DuplicateSequence,
    MismatchedDigest,
    DuplicateCompletion,
    OutputLimitExceeded,
    AbsenceUnproven,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchState {
    Reserved,
    Dispatched,
    Completed,
}

#[derive(Debug)]
struct BoundWork {
    sequence: u64,
    digest: [u8; 32],
    state: DispatchState,
    output_released: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancellationDisposition {
    Retaining,
    Indeterminate,
    Completed,
}

#[derive(Debug)]
pub(crate) struct Correspondence {
    generation: u64,
    next_sequence: u64,
    bound: Option<BoundWork>,
}

impl Correspondence {
    pub(crate) fn new(generation: u64, next_sequence: u64) -> Self {
        Self {
            generation,
            next_sequence,
            bound: None,
        }
    }

    pub(crate) fn reserve(&mut self, digest: [u8; 32]) -> Result<u64, ProtocolFault> {
        if self.bound.is_some() {
            return Err(ProtocolFault::DuplicateSequence);
        }
        self.bound = Some(BoundWork {
            sequence: self.next_sequence,
            digest,
            state: DispatchState::Reserved,
            output_released: false,
        });
        Ok(self.next_sequence)
    }

    pub(crate) fn retry(&self, digest: [u8; 32]) -> Result<u64, ProtocolFault> {
        let bound = self.bound.as_ref().ok_or(ProtocolFault::StaleSequence)?;
        if bound.state != DispatchState::Reserved {
            return Err(ProtocolFault::DuplicateSequence);
        }
        if bound.digest != digest {
            return Err(ProtocolFault::MismatchedDigest);
        }
        Ok(bound.sequence)
    }

    pub(crate) fn commit_dispatch(
        &mut self,
        generation: u64,
        sequence: u64,
    ) -> Result<(), ProtocolFault> {
        let bound = self.validate(generation, sequence)?;
        if bound.state != DispatchState::Reserved {
            return Err(ProtocolFault::DuplicateSequence);
        }
        bound.state = DispatchState::Dispatched;
        Ok(())
    }

    pub(crate) fn complete(
        &mut self,
        generation: u64,
        sequence: u64,
        digest: [u8; 32],
        output_len: usize,
        output_limit: usize,
    ) -> Result<(), ProtocolFault> {
        let bound = self.validate(generation, sequence)?;
        if bound.state == DispatchState::Completed || bound.output_released {
            return Err(ProtocolFault::DuplicateCompletion);
        }
        if bound.state != DispatchState::Dispatched {
            return Err(ProtocolFault::StaleSequence);
        }
        if bound.digest != digest {
            return Err(ProtocolFault::MismatchedDigest);
        }
        if output_len > output_limit {
            return Err(ProtocolFault::OutputLimitExceeded);
        }
        bound.state = DispatchState::Completed;
        Ok(())
    }

    pub(crate) fn release_output(&mut self) -> Result<(), ProtocolFault> {
        let bound = self.bound.as_mut().ok_or(ProtocolFault::StaleSequence)?;
        if bound.state != DispatchState::Completed || bound.output_released {
            return Err(ProtocolFault::DuplicateCompletion);
        }
        bound.output_released = true;
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .ok_or(ProtocolFault::SkippedSequence)?;
        self.bound = None;
        Ok(())
    }

    pub(crate) fn cancel(&self) -> CancellationDisposition {
        match self.bound.as_ref().map(|bound| bound.state) {
            Some(DispatchState::Reserved) => CancellationDisposition::Retaining,
            Some(DispatchState::Dispatched) => CancellationDisposition::Indeterminate,
            Some(DispatchState::Completed) => CancellationDisposition::Completed,
            None => CancellationDisposition::Retaining,
        }
    }

    fn validate(
        &mut self,
        generation: u64,
        sequence: u64,
    ) -> Result<&mut BoundWork, ProtocolFault> {
        if generation != self.generation {
            return Err(ProtocolFault::ForeignGeneration);
        }
        if sequence < self.next_sequence {
            return Err(ProtocolFault::StaleSequence);
        }
        if sequence > self.next_sequence {
            return Err(ProtocolFault::SkippedSequence);
        }
        self.bound.as_mut().ok_or(ProtocolFault::StaleSequence)
    }
}

pub(crate) fn prove_terminal_absence(
    pidfd_terminal: bool,
    cgroup_populated_zero: bool,
) -> Result<(), ProtocolFault> {
    if pidfd_terminal && cgroup_populated_zero {
        Ok(())
    } else {
        Err(ProtocolFault::AbsenceUnproven)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GENERATION: u64 = 41;
    const DIGEST: [u8; 32] = [7; 32];

    #[test]
    fn foreign_stale_skipped_and_duplicate_correspondence_are_typed_faults() {
        let mut state = Correspondence::new(GENERATION, 9);
        assert_eq!(state.reserve(DIGEST), Ok(9));
        assert_eq!(
            state.commit_dispatch(GENERATION + 1, 9),
            Err(ProtocolFault::ForeignGeneration)
        );
        assert_eq!(
            state.commit_dispatch(GENERATION, 8),
            Err(ProtocolFault::StaleSequence)
        );
        assert_eq!(
            state.commit_dispatch(GENERATION, 10),
            Err(ProtocolFault::SkippedSequence)
        );
        assert_eq!(state.commit_dispatch(GENERATION, 9), Ok(()));
        assert_eq!(
            state.commit_dispatch(GENERATION, 9),
            Err(ProtocolFault::DuplicateSequence)
        );
    }

    #[test]
    fn duplicate_completion_cannot_advance_or_release_output_twice() {
        let mut state = Correspondence::new(GENERATION, 1);
        state.reserve(DIGEST).unwrap();
        state.commit_dispatch(GENERATION, 1).unwrap();
        state.complete(GENERATION, 1, DIGEST, 4, 8).unwrap();
        assert_eq!(
            state.complete(GENERATION, 1, DIGEST, 4, 8),
            Err(ProtocolFault::DuplicateCompletion)
        );
        state.release_output().unwrap();
        assert_eq!(state.release_output(), Err(ProtocolFault::StaleSequence));
        assert_eq!(state.reserve(DIGEST), Ok(2));
    }

    #[test]
    fn cancel_before_dispatch_retains_and_cancel_after_dispatch_never_remints_work() {
        let mut state = Correspondence::new(GENERATION, 1);
        state.reserve(DIGEST).unwrap();
        assert_eq!(state.cancel(), CancellationDisposition::Retaining);
        state.commit_dispatch(GENERATION, 1).unwrap();
        assert_eq!(state.cancel(), CancellationDisposition::Indeterminate);
        assert_eq!(state.retry(DIGEST), Err(ProtocolFault::DuplicateSequence));
    }

    #[test]
    fn output_overflow_is_indeterminate_and_never_returns_truncated_output() {
        let mut state = Correspondence::new(GENERATION, 1);
        state.reserve(DIGEST).unwrap();
        state.commit_dispatch(GENERATION, 1).unwrap();
        assert_eq!(
            state.complete(GENERATION, 1, DIGEST, 9, 8),
            Err(ProtocolFault::OutputLimitExceeded)
        );
        assert_eq!(
            state.release_output(),
            Err(ProtocolFault::DuplicateCompletion)
        );
    }

    #[test]
    fn shutdown_receipt_requires_pidfd_exit_and_populated_zero() {
        assert_eq!(
            prove_terminal_absence(true, false),
            Err(ProtocolFault::AbsenceUnproven)
        );
        assert_eq!(
            prove_terminal_absence(false, true),
            Err(ProtocolFault::AbsenceUnproven)
        );
        assert_eq!(prove_terminal_absence(true, true), Ok(()));
    }
}
