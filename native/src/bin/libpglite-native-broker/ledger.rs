use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const LEDGER_DIR: &str = ".libpglite-native";
const LEDGER_FILE: &str = "ledger";
const LOCK_FILE: &str = "lock";
const SPOOL_FILE: &str = "output.spool";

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
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown ledger state",
            )),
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
    pub(crate) spool_bytes: usize,
    pub(crate) terminal_absence: bool,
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
        let record = match read_record(&directory.join(LEDGER_FILE))? {
            Some(record) if record.state != DurableState::Terminal => record,
            Some(_) | None => return Ok(None),
        };
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(directory.join(LOCK_FILE))?;
        let lock_rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if lock_rc != 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "data directory ledger is busy",
            ));
        }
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

        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(directory.join(LOCK_FILE))?;
        let lock_rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if lock_rc != 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "data directory ledger is busy",
            ));
        }

        let previous = read_record(&directory.join(LEDGER_FILE))?;
        if let Some(record) = &previous
            && record.state != DurableState::Terminal
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "nonterminal generation requires recovery",
            ));
        }
        let generation = match previous.as_ref() {
            Some(record) => record.generation.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "generation exhausted")
            })?,
            None => 1,
        };
        let record = LedgerRecord {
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
            spool_bytes: 0,
            terminal_absence: false,
        };
        let ledger = Self {
            directory,
            _lock: lock,
            record,
        };
        ledger.persist()?;
        Ok(ledger)
    }

    pub(crate) fn persist(&self) -> io::Result<()> {
        let bytes = render(&self.record);
        let temporary = self
            .directory
            .join(format!("ledger.tmp.{}", std::process::id()));
        let final_path = self.directory.join(LEDGER_FILE);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(bytes.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, &final_path)?;
        fsync_dir(&self.directory)
    }

    pub(crate) fn reserve(&mut self, digest: String) -> io::Result<u64> {
        if self.record.state != DurableState::Admitted
            && self.record.state != DurableState::Completed
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "generation cannot reserve",
            ));
        }
        if self.record.state == DurableState::Completed {
            match fs::remove_file(self.directory.join(SPOOL_FILE)) {
                Ok(()) => fsync_dir(&self.directory)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        self.record.state = DurableState::Reserved;
        self.record.work_digest = digest;
        self.record.spool_bytes = 0;
        self.persist()?;
        Ok(self.record.next_sequence)
    }

    pub(crate) fn dispatch(&mut self) -> io::Result<()> {
        if self.record.state != DurableState::Reserved {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "sequence is not reserved",
            ));
        }
        self.record.state = DurableState::Dispatched;
        self.persist()
    }

    pub(crate) fn complete(&mut self, output: &[u8]) -> io::Result<()> {
        if self.record.state != DurableState::Dispatched {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "sequence is not dispatched",
            ));
        }
        let temporary = self
            .directory
            .join(format!("output.spool.tmp.{}", std::process::id()));
        let mut spool = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        spool.write_all(output)?;
        spool.sync_all()?;
        fs::rename(&temporary, self.directory.join(SPOOL_FILE))?;
        fsync_dir(&self.directory)?;
        self.record.state = DurableState::Completed;
        self.record.spool_bytes = output.len();
        self.record.next_sequence = self
            .record
            .next_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sequence exhausted"))?;
        self.persist()
    }

    pub(crate) fn quarantine(&mut self) -> io::Result<()> {
        self.record.state = DurableState::Quarantined;
        self.record.terminal_absence = false;
        self.persist()
    }

    pub(crate) fn terminal(&mut self) -> io::Result<()> {
        self.record.state = DurableState::Terminal;
        self.record.terminal_absence = true;
        self.persist()
    }
}

fn render(record: &LedgerRecord) -> String {
    format!(
        concat!(
            "format=libpglite-native-ledger-v1\n",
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
            "spool_bytes={}\n",
            "terminal_absence={}\n"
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
        record.spool_bytes,
        if record.terminal_absence {
            "pidfd_exit+cgroup_populated_zero"
        } else {
            "unproven"
        }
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
    let value = |key: &str| -> io::Result<&str> {
        contents
            .lines()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.strip_prefix('='))
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ledger field missing"))
    };
    if value("format")? != "libpglite-native-ledger-v1" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown ledger format",
        ));
    }
    Ok(Some(LedgerRecord {
        generation: value("generation")?
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid generation"))?,
        next_sequence: value("next_sequence")?
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid sequence"))?,
        state: DurableState::parse(value("state")?)?,
        boot_id: value("boot_id")?.to_owned(),
        broker_invocation: value("broker_invocation")?.to_owned(),
        service_unit: value("service_unit")?.to_owned(),
        service_invocation: value("service_invocation")?.to_owned(),
        worker_pid: value("worker_pid")?
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid worker pid"))?,
        cgroup: value("cgroup")?.to_owned(),
        work_digest: value("work_digest")?.to_owned(),
        spool_bytes: value("spool_bytes")?
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid spool size"))?,
        terminal_absence: value("terminal_absence")? == "pidfd_exit+cgroup_populated_zero",
    }))
}

fn fsync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn set_private_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

use std::os::unix::fs::OpenOptionsExt;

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

    #[test]
    fn completion_spool_is_durable_before_completed_ledger_commit() {
        let data_dir = temp_data_dir("spool");
        fs::create_dir_all(&data_dir).unwrap();
        {
            let mut ledger = DurableLedger::admit(&data_dir, "boot".into(), "broker".into())
                .expect("admit ledger");
            ledger.record.state = DurableState::Admitted;
            ledger.persist().unwrap();
            ledger.reserve("digest".into()).unwrap();
            ledger.dispatch().unwrap();
            ledger.complete(b"bounded output").unwrap();

            assert_eq!(
                fs::read(data_dir.join(LEDGER_DIR).join(SPOOL_FILE)).unwrap(),
                b"bounded output"
            );
            let persisted =
                fs::read_to_string(data_dir.join(LEDGER_DIR).join(LEDGER_FILE)).unwrap();
            assert!(persisted.contains("state=completed\n"));
            assert!(persisted.contains("spool_bytes=14\n"));
        }
        fs::remove_dir_all(data_dir).unwrap();
    }
}
