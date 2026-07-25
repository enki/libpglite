use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const LEDGER_DIR: &str = ".libpglite-native";
const LEDGER_FILE: &str = "ledger";
const LOCK_FILE: &str = "lock";
const QUARANTINE_FILE: &str = "quarantine";
const PROTOCOL_SPOOL_FILE: &str = "protocol.spool";
const STDOUT_SPOOL_FILE: &str = "stdout.spool";
const STDERR_SPOOL_FILE: &str = "stderr.spool";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DurableState {
    Admitting,
    Admitted,
    Reserved,
    Dispatched,
    Completed,
    Closing,
    Terminal,
    Quarantined,
}

impl DurableState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Admitting => "admitting",
            Self::Admitted => "admitted",
            Self::Reserved => "reserved",
            Self::Dispatched => "dispatched",
            Self::Completed => "completed",
            Self::Closing => "closing",
            Self::Terminal => "terminal",
            Self::Quarantined => "quarantined",
        }
    }

    fn parse(value: &str) -> io::Result<Self> {
        match value {
            "admitting" => Ok(Self::Admitting),
            "admitted" => Ok(Self::Admitted),
            "reserved" => Ok(Self::Reserved),
            "dispatched" => Ok(Self::Dispatched),
            "completed" => Ok(Self::Completed),
            "closing" => Ok(Self::Closing),
            "terminal" => Ok(Self::Terminal),
            "quarantined" => Ok(Self::Quarantined),
            _ => Err(invalid("unknown ledger state")),
        }
    }
}

#[derive(Debug)]
pub(crate) struct LedgerRecord {
    pub(crate) generation: u64,
    pub(crate) next_sequence: u64,
    pub(crate) state: DurableState,
    pub(crate) boot_id: String,
    pub(crate) broker_invocation: String,
    pub(crate) service_unit: String,
    pub(crate) service_invocation: String,
    pub(crate) worker_pid: i32,
    pub(crate) cgroup: String,
    pub(crate) work_digest: String,
    pub(crate) work_kind: u16,
    pub(crate) spool_bytes: usize,
    pub(crate) protocol_bytes: usize,
    pub(crate) output_digest: String,
    pub(crate) terminal_absence: bool,
    pub(crate) data_device: u64,
    pub(crate) data_inode: u64,
}

#[derive(Debug)]
pub(crate) struct DurableLedger {
    directory: PathBuf,
    _lock: File,
    pub(crate) record: LedgerRecord,
}

impl DurableLedger {
    pub(crate) fn recover(data_dir: &Path) -> io::Result<Option<Self>> {
        let directory = data_dir.join(LEDGER_DIR);
        let record = match read_record(&directory.join(LEDGER_FILE)) {
            Ok(Some(record)) if record.state != DurableState::Terminal => record,
            Ok(Some(_)) | Ok(None) => return Ok(None),
            Err(error) => {
                durable_quarantine(data_dir, "ledger-corrupt")?;
                return Err(error);
            }
        };
        verify_data_identity(data_dir, &record)?;
        let lock = lock_directory(&directory)?;
        Ok(Some(Self {
            directory,
            _lock: lock,
            record,
        }))
    }

    pub(crate) fn admit(
        data_dir: &Path,
        boot_id: String,
        broker_invocation: String,
    ) -> io::Result<Self> {
        let directory = data_dir.join(LEDGER_DIR);
        fs::create_dir_all(&directory)?;
        set_private_mode(&directory)?;
        fsync_dir(data_dir)?;
        if directory.join(QUARANTINE_FILE).exists() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "durable quarantine is present",
            ));
        }
        let lock = lock_directory(&directory)?;
        let previous = match read_record(&directory.join(LEDGER_FILE)) {
            Ok(previous) => previous,
            Err(error) => {
                durable_quarantine(data_dir, "ledger-corrupt")?;
                return Err(error);
            }
        };
        if let Some(record) = &previous {
            verify_data_identity(data_dir, record)?;
            if record.state != DurableState::Terminal {
                return Err(invalid("nonterminal generation requires recovery"));
            }
        }
        let generation = match previous.as_ref() {
            Some(record) => record
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation exhausted"))?,
            None => 1,
        };
        let (data_device, data_inode) = data_identity(data_dir)?;
        let ledger = Self {
            directory,
            _lock: lock,
            record: LedgerRecord {
                generation,
                next_sequence: 1,
                state: DurableState::Admitting,
                boot_id,
                broker_invocation,
                service_unit: String::new(),
                service_invocation: String::new(),
                worker_pid: 0,
                cgroup: String::new(),
                work_digest: String::new(),
                work_kind: 0,
                spool_bytes: 0,
                protocol_bytes: 0,
                output_digest: String::new(),
                terminal_absence: false,
                data_device,
                data_inode,
            },
        };
        ledger.persist()?;
        Ok(ledger)
    }

    pub(crate) fn persist(&self) -> io::Result<()> {
        atomic_write(
            &self.directory,
            LEDGER_FILE,
            render(&self.record).as_bytes(),
        )
    }

    pub(crate) fn reserve(&mut self, digest: String, work_kind: u16) -> io::Result<u64> {
        if self.record.state != DurableState::Admitted
            && self.record.state != DurableState::Completed
        {
            return Err(invalid("generation cannot reserve"));
        }
        self.reset_spools()?;
        self.record.state = DurableState::Reserved;
        self.record.work_digest = digest;
        self.record.work_kind = work_kind;
        self.record.spool_bytes = 0;
        self.record.protocol_bytes = 0;
        self.record.output_digest.clear();
        self.persist()?;
        Ok(self.record.next_sequence)
    }

    pub(crate) fn dispatch(&mut self) -> io::Result<()> {
        if self.record.state != DurableState::Reserved {
            return Err(invalid("sequence is not reserved"));
        }
        self.record.state = DurableState::Dispatched;
        self.persist()
    }

    pub(crate) fn append_output(
        &mut self,
        stream: u8,
        output: &[u8],
        limit: usize,
    ) -> io::Result<()> {
        if self.record.state != DurableState::Dispatched {
            return Err(invalid("output arrived outside dispatched state"));
        }
        let next_total = self
            .record
            .spool_bytes
            .checked_add(output.len())
            .filter(|total| *total <= limit)
            .ok_or_else(|| io::Error::new(io::ErrorKind::FileTooLarge, "output limit exceeded"))?;
        let spool = match stream {
            0 => PROTOCOL_SPOOL_FILE,
            1 => STDOUT_SPOOL_FILE,
            2 => STDERR_SPOOL_FILE,
            _ => return Err(invalid("unknown output stream")),
        };
        let mut file = OpenOptions::new()
            .append(true)
            .write(true)
            .open(self.directory.join(spool))?;
        file.write_all(output)?;
        file.sync_data()?;
        self.record.spool_bytes = next_total;
        if stream == 0 {
            self.record.protocol_bytes = self
                .record
                .protocol_bytes
                .checked_add(output.len())
                .ok_or_else(|| invalid("protocol spool size exhausted"))?;
        }
        self.persist()
    }

    pub(crate) fn complete(&mut self) -> io::Result<()> {
        if self.record.state != DurableState::Dispatched {
            return Err(invalid("sequence is not dispatched"));
        }
        let output = fs::read(self.directory.join(PROTOCOL_SPOOL_FILE))?;
        if output.len() != self.record.protocol_bytes {
            return Err(invalid("protocol spool length mismatch"));
        }
        self.record.state = DurableState::Completed;
        self.record.output_digest = digest_bytes(&output);
        self.record.next_sequence = self
            .record
            .next_sequence
            .checked_add(1)
            .ok_or_else(|| invalid("sequence exhausted"))?;
        self.persist()
    }

    pub(crate) fn completed_output(&self) -> io::Result<Vec<u8>> {
        if self.record.state != DurableState::Completed {
            return Err(invalid("completed output is unavailable"));
        }
        let output = fs::read(self.directory.join(PROTOCOL_SPOOL_FILE))?;
        if output.len() != self.record.protocol_bytes
            || digest_bytes(&output) != self.record.output_digest
        {
            return Err(invalid("completed output correspondence mismatch"));
        }
        Ok(output)
    }

    pub(crate) fn quarantine(&mut self) -> io::Result<()> {
        self.record.state = DurableState::Quarantined;
        self.record.terminal_absence = false;
        self.persist()
    }

    pub(crate) fn closing(&mut self) -> io::Result<()> {
        if !matches!(
            self.record.state,
            DurableState::Quarantined | DurableState::Completed
        ) {
            self.record.state = DurableState::Closing;
        }
        self.persist()
    }

    pub(crate) fn terminal(&mut self) -> io::Result<()> {
        if !matches!(
            self.record.state,
            DurableState::Quarantined | DurableState::Completed
        ) {
            self.record.state = DurableState::Terminal;
        }
        self.record.terminal_absence = true;
        self.persist()
    }

    pub(crate) fn prepare_successor(
        &mut self,
        boot_id: String,
        broker_invocation: String,
    ) -> io::Result<()> {
        if self.record.state != DurableState::Completed || !self.record.terminal_absence {
            return Err(invalid("completed recovery absence is not proven"));
        }
        self.record.generation = self
            .record
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation exhausted"))?;
        self.record.next_sequence = 1;
        self.record.state = DurableState::Admitting;
        self.record.boot_id = boot_id;
        self.record.broker_invocation = broker_invocation;
        self.record.service_unit.clear();
        self.record.service_invocation.clear();
        self.record.worker_pid = 0;
        self.record.cgroup.clear();
        self.record.work_digest.clear();
        self.record.work_kind = 0;
        self.record.terminal_absence = false;
        self.persist()
    }

    fn reset_spools(&self) -> io::Result<()> {
        for name in [PROTOCOL_SPOOL_FILE, STDOUT_SPOOL_FILE, STDERR_SPOOL_FILE] {
            let file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(self.directory.join(name))?;
            file.sync_all()?;
        }
        fsync_dir(&self.directory)
    }
}

pub(crate) fn durable_quarantine(data_dir: &Path, reason: &str) -> io::Result<()> {
    let directory = data_dir.join(LEDGER_DIR);
    fs::create_dir_all(&directory)?;
    set_private_mode(&directory)?;
    atomic_write(
        &directory,
        QUARANTINE_FILE,
        format!("{reason}\n").as_bytes(),
    )?;
    fsync_dir(data_dir)
}

fn render(record: &LedgerRecord) -> String {
    format!(
        concat!(
            "format=libpglite-native-ledger-v2\n",
            "generation={}\n",
            "next_sequence={}\n",
            "state={}\n",
            "boot_id={}\n",
            "broker_invocation={}\n",
            "service_unit={}\n",
            "service_invocation={}\n",
            "worker_pid={}\n",
            "cgroup={}\n",
            "work_digest={}\n",
            "work_kind={}\n",
            "spool_bytes={}\n",
            "protocol_bytes={}\n",
            "output_digest={}\n",
            "terminal_absence={}\n",
            "data_device={}\n",
            "data_inode={}\n"
        ),
        record.generation,
        record.next_sequence,
        record.state.as_str(),
        record.boot_id,
        record.broker_invocation,
        record.service_unit,
        record.service_invocation,
        record.worker_pid,
        record.cgroup,
        record.work_digest,
        record.work_kind,
        record.spool_bytes,
        record.protocol_bytes,
        record.output_digest,
        if record.terminal_absence {
            "pidfd_exit+cgroup_populated_zero"
        } else {
            "unproven"
        },
        record.data_device,
        record.data_inode,
    )
}

fn read_record(path: &Path) -> io::Result<Option<LedgerRecord>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    if field(&contents, "format")? != "libpglite-native-ledger-v2" {
        return Err(invalid("unknown ledger format"));
    }
    Ok(Some(LedgerRecord {
        generation: parse_field(&contents, "generation", "generation")?,
        next_sequence: parse_field(&contents, "next_sequence", "sequence")?,
        state: DurableState::parse(field(&contents, "state")?)?,
        boot_id: field(&contents, "boot_id")?.to_owned(),
        broker_invocation: field(&contents, "broker_invocation")?.to_owned(),
        service_unit: field(&contents, "service_unit")?.to_owned(),
        service_invocation: field(&contents, "service_invocation")?.to_owned(),
        worker_pid: parse_field(&contents, "worker_pid", "worker pid")?,
        cgroup: field(&contents, "cgroup")?.to_owned(),
        work_digest: field(&contents, "work_digest")?.to_owned(),
        work_kind: parse_field(&contents, "work_kind", "work kind")?,
        spool_bytes: parse_field(&contents, "spool_bytes", "spool size")?,
        protocol_bytes: parse_field(&contents, "protocol_bytes", "protocol size")?,
        output_digest: field(&contents, "output_digest")?.to_owned(),
        terminal_absence: field(&contents, "terminal_absence")?
            == "pidfd_exit+cgroup_populated_zero",
        data_device: parse_field(&contents, "data_device", "data device")?,
        data_inode: parse_field(&contents, "data_inode", "data inode")?,
    }))
}

fn field<'a>(contents: &'a str, key: &str) -> io::Result<&'a str> {
    contents
        .lines()
        .find_map(|line| {
            line.strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('='))
        })
        .ok_or_else(|| invalid("ledger field missing"))
}

fn parse_field<T: std::str::FromStr>(contents: &str, key: &str, label: &str) -> io::Result<T> {
    field(contents, key)?
        .parse()
        .map_err(|_| invalid(&format!("invalid {label}")))
}

fn lock_directory(directory: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(directory.join(LOCK_FILE))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "data directory ledger is busy",
        ));
    }
    Ok(lock)
}

fn atomic_write(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temporary = directory.join(format!("{name}.tmp.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temporary, directory.join(name))?;
    fsync_dir(directory)
}

fn data_identity(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

fn verify_data_identity(path: &Path, record: &LedgerRecord) -> io::Result<()> {
    let (device, inode) = data_identity(path)?;
    if device == record.data_device && inode == record.data_inode {
        Ok(())
    } else {
        durable_quarantine(path, "data-directory-identity-mismatch")?;
        Err(invalid("data directory identity changed"))
    }
}

fn digest_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn fsync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn set_private_mode(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "libpglite-ledger-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ))
    }

    fn commit_recoverable_output(data_dir: &Path, output: &[u8]) {
        let mut ledger =
            DurableLedger::admit(data_dir, "boot".into(), "broker".into()).expect("admit ledger");
        ledger.record.state = DurableState::Admitted;
        ledger.persist().unwrap();
        ledger.reserve("digest".into(), 4).unwrap();
        ledger.dispatch().unwrap();
        ledger.append_output(0, output, 1024).unwrap();
        ledger.complete().unwrap();
        ledger.terminal().unwrap();
    }

    #[test]
    fn continuous_spools_are_durable_before_completed_ledger_commit() {
        let data_dir = temp_data_dir("spool");
        fs::create_dir_all(&data_dir).unwrap();
        {
            let mut ledger = DurableLedger::admit(&data_dir, "boot".into(), "broker".into())
                .expect("admit ledger");
            ledger.record.state = DurableState::Admitted;
            ledger.persist().unwrap();
            ledger.reserve("digest".into(), 4).unwrap();
            ledger.dispatch().unwrap();
            ledger.append_output(0, b"protocol", 1024).unwrap();
            ledger.append_output(1, b"stdout", 1024).unwrap();
            ledger.append_output(2, b"stderr", 1024).unwrap();
            ledger.complete().unwrap();

            assert_eq!(ledger.completed_output().unwrap(), b"protocol");
            assert_eq!(
                fs::read(data_dir.join(LEDGER_DIR).join(STDOUT_SPOOL_FILE)).unwrap(),
                b"stdout"
            );
            let persisted =
                fs::read_to_string(data_dir.join(LEDGER_DIR).join(LEDGER_FILE)).unwrap();
            assert!(persisted.contains("state=completed\n"));
            assert!(persisted.contains("spool_bytes=20\n"));
        }
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn corrupt_ledger_durably_quarantines_the_directory() {
        let data_dir = temp_data_dir("corrupt");
        fs::create_dir_all(data_dir.join(LEDGER_DIR)).unwrap();
        fs::write(data_dir.join(LEDGER_DIR).join(LEDGER_FILE), b"corrupt\n").unwrap();

        assert!(DurableLedger::recover(&data_dir).is_err());
        assert_eq!(
            fs::read_to_string(data_dir.join(LEDGER_DIR).join(QUARANTINE_FILE)).unwrap(),
            "ledger-corrupt\n"
        );
        assert!(DurableLedger::admit(&data_dir, "boot".into(), "broker".into()).is_err());
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn completed_output_survives_disconnect_and_recovery_advances_generation_once() {
        let data_dir = temp_data_dir("completed-recovery");
        fs::create_dir_all(&data_dir).unwrap();
        commit_recoverable_output(&data_dir, b"durable completion");

        {
            let mut recovered = DurableLedger::recover(&data_dir)
                .unwrap()
                .expect("completed generation is recoverable");
            assert_eq!(recovered.record.state, DurableState::Completed);
            assert!(recovered.record.terminal_absence);
            assert_eq!(recovered.completed_output().unwrap(), b"durable completion");
            assert_eq!(recovered.record.generation, 1);

            recovered
                .prepare_successor("next-boot".into(), "next-broker".into())
                .unwrap();
            assert_eq!(recovered.record.generation, 2);
            assert_eq!(recovered.record.next_sequence, 1);
            assert_eq!(recovered.record.state, DurableState::Admitting);
            assert!(recovered.completed_output().is_err());
            assert!(
                recovered
                    .prepare_successor("third-boot".into(), "third-broker".into())
                    .is_err()
            );
        }

        let recovered = DurableLedger::recover(&data_dir)
            .unwrap()
            .expect("successor admission remains durable");
        assert_eq!(recovered.record.generation, 2);
        assert_eq!(recovered.record.state, DurableState::Admitting);
        drop(recovered);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn corrupt_completed_spool_becomes_durable_quarantine() {
        let data_dir = temp_data_dir("corrupt-completed-spool");
        fs::create_dir_all(&data_dir).unwrap();
        commit_recoverable_output(&data_dir, b"exact completion");
        fs::write(
            data_dir.join(LEDGER_DIR).join(PROTOCOL_SPOOL_FILE),
            b"tampered completion",
        )
        .unwrap();

        {
            let mut recovered = DurableLedger::recover(&data_dir)
                .unwrap()
                .expect("completed generation is present");
            assert!(recovered.completed_output().is_err());
            recovered.quarantine().unwrap();
        }

        let quarantined = DurableLedger::recover(&data_dir)
            .unwrap()
            .expect("quarantine remains recoverable only for containment");
        assert_eq!(quarantined.record.state, DurableState::Quarantined);
        assert!(!quarantined.record.terminal_absence);
        assert!(quarantined.completed_output().is_err());
        drop(quarantined);
        fs::remove_dir_all(data_dir).unwrap();
    }
}
