//! Private, authenticated parent control. No endpoint/token is placed in script
//! data, environment, arguments or on-disk test metadata.
mod wire;
use scr_runtime::{
    NativeResult, PermissionConfig, PermissionPrompt, PermissionPromptChoice as Choice,
    PermissionPromptRequest, RuntimeOptions,
    permissions::{Permission, Rule},
};
use std::{
    io,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use wire::*;

#[derive(Clone)]
pub(crate) struct Factory {
    pub base: PermissionConfig,
    audit: Option<Arc<super::audit::Sink>>,
    script: PathBuf,
    no_prompt: bool,
    web: bool,
}
impl std::fmt::Debug for Factory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParentPermissionController")
    }
}
struct Guard(Arc<AtomicBool>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
impl Factory {
    pub fn new(prepared: &super::Prepared, script: &Path, web: bool) -> Result<Self, String> {
        let mut options = RuntimeOptions::default();
        prepared.apply(&mut options)?;
        Ok(Self {
            base: options.context.permissions.without_audit_service(),
            audit: prepared.audit.clone(),
            script: script.to_owned(),
            no_prompt: prepared.no_prompt,
            web,
        })
    }
    pub fn begin_for(&self, script: &Path) -> io::Result<scr_web::ExecutionControlLease> {
        self.begin_authorized(script, None)
    }
    fn begin_authorized(
        &self,
        script: &Path,
        service: Option<Arc<dyn PermissionPrompt>>,
    ) -> io::Result<scr_web::ExecutionControlLease> {
        let config = self.base.fork().map_err(|_| invalid())?;
        if self.web {
            config
                .revoke_permission(Rule::all(Permission::Run))
                .map_err(|_| invalid())?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut options = RuntimeOptions {
            interrupt_flag: Some(stop.clone()),
            ..Default::default()
        };
        options.context.permissions = config;
        if self.no_prompt {
            options.context.permissions =
                options.context.permissions.clone().without_prompt_service();
        } else if let Some(service) = service {
            options.context.permissions = options
                .context
                .permissions
                .clone()
                .with_prompt_service(service, Some(stop.clone()));
        } else {
            super::prompt::install(&mut options, script, self.no_prompt);
        }
        let config = options.context.permissions;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let mut bootstrap = Bootstrap {
            version: 2,
            audit: self.audit.is_some(),
            address: listener.local_addr()?,
            token: [0; 32],
            execution: [0; 16],
        };
        getrandom::fill(&mut bootstrap.token)
            .map_err(|_| io::Error::other("permission control entropy unavailable"))?;
        getrandom::fill(&mut bootstrap.execution)
            .map_err(|_| io::Error::other("permission control entropy unavailable"))?;
        let startup = encode(&bootstrap)?;
        let master = self.base.clone();
        let audit = self.audit.clone();
        let flag = stop.clone();
        thread::Builder::new()
            .name("scripta-permission-parent".into())
            .spawn(move || {
                let _ = serve(listener, bootstrap, config, master, flag.clone(), audit);
                flag.store(true, Ordering::Release);
            })?;
        Ok(scr_web::ExecutionControlLease {
            startup,
            guard: Arc::new(Guard(stop)),
        })
    }
}
impl scr_web::ExecutionControlHost for Factory {
    fn begin(&self) -> io::Result<scr_web::ExecutionControlLease> {
        self.begin_for(&self.script)
    }
}
fn reductions(config: &PermissionConfig) -> io::Result<Vec<RuleData>> {
    config
        .manager()
        .snapshot()
        .map_err(|_| invalid())?
        .revocations
        .iter()
        .map(|r| RuleData::new(r).map_err(|_| invalid()))
        .collect()
}
fn apply(config: &PermissionConfig, rules: Vec<RuleData>) -> NativeResult<()> {
    if rules.len() > 1024 {
        return Err(native());
    }
    for rule in rules {
        config.revoke_permission(rule.rule()?)?;
    }
    Ok(())
}
fn serve(
    listener: TcpListener,
    bootstrap: Bootstrap,
    config: PermissionConfig,
    master: PermissionConfig,
    stop: Arc<AtomicBool>,
    audit: Option<Arc<super::audit::Sink>>,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut attempts = 0;
    let mut frames = loop {
        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(invalid());
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                attempts += 1;
                if attempts > 16 || !peer.ip().is_loopback() {
                    return Err(invalid());
                }
                let mut candidate = Frames::new(stream, 1024)?;
                let until = Instant::now() + Duration::from_millis(250);
                let mut authenticated = false;
                while Instant::now() < until && !stop.load(Ordering::Acquire) {
                    match candidate.read::<ToParent>() {
                        Ok(Some(ToParent::Hello { execution, token })) => {
                            authenticated =
                                execution == bootstrap.execution && token == bootstrap.token;
                            break;
                        }
                        Ok(None) => {}
                        _ => break,
                    }
                }
                if authenticated {
                    candidate.limit = MAX;
                    break candidate;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e),
        }
    };
    drop(listener);
    let mut master_generation = None;
    let mut master_count = 0;
    let mut published = None;
    let mut revision = 0u64;
    let mut sequence = 0u64;
    type Pending = (u64, Rule, mpsc::Receiver<NativeResult<bool>>);
    let mut pending: Option<Pending> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let current = master.manager().generation().ok_or_else(invalid)?;
        if master_generation != Some(current) {
            let snapshot = master.manager().snapshot().map_err(|_| invalid())?;
            for rule in snapshot.revocations.iter().skip(master_count) {
                config
                    .revoke_permission(rule.clone())
                    .map_err(|_| invalid())?;
            }
            master_count = snapshot.revocations.len();
            master_generation = Some(current);
        }
        let generation = config.manager().generation().ok_or_else(invalid)?;
        if published != Some(generation) {
            revision = revision.checked_add(1).ok_or_else(invalid)?;
            frames.send(&ToChild::Update {
                execution: bootstrap.execution,
                revision,
                revoked: reductions(&config)?,
            })?;
            published = Some(generation);
        }
        if let Some((id, rule, result)) = &pending {
            match result.try_recv() {
                Ok(outcome) => {
                    let allowed = outcome.unwrap_or(false) && config.check_permission(rule);
                    let category =
                        allowed && config.check_permission(&Rule::all(rule.permission()));
                    let roots = if allowed {
                        let granted = if category {
                            Rule::all(rule.permission())
                        } else {
                            rule.clone()
                        };
                        config
                            .prepare_permission_roots(&granted)
                            .map_err(|_| invalid())?
                            .into_iter()
                            .map(|root| {
                                Ok(Root {
                                    path: root.path.to_str().ok_or_else(invalid)?.to_owned(),
                                    device: root.device,
                                    inode: root.inode,
                                })
                            })
                            .collect::<io::Result<Vec<_>>>()?
                    } else {
                        Vec::new()
                    };
                    // A completed approval may have changed manager generation.
                    let generation = config.manager().generation().ok_or_else(invalid)?;
                    if published != Some(generation) {
                        revision = revision.checked_add(1).ok_or_else(invalid)?;
                        frames.send(&ToChild::Update {
                            execution: bootstrap.execution,
                            revision,
                            revoked: reductions(&config)?,
                        })?;
                        published = Some(generation);
                    }
                    frames.send(&ToChild::Answer {
                        execution: bootstrap.execution,
                        revision,
                        sequence: *id,
                        allowed,
                        category,
                        roots,
                    })?;
                    pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(_) => return Err(invalid()),
            }
        }
        if let Some(message) = frames.read::<ToParent>()? {
            match message {
                ToParent::Audit {
                    sequence: id,
                    record,
                } => {
                    if Some(id) != sequence.checked_add(1) {
                        return Err(invalid());
                    }
                    sequence = id;
                    let sink = audit.as_ref().ok_or_else(invalid)?;
                    let execution = bootstrap
                        .execution
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>();
                    sink.record_for(&execution, &record)
                        .map_err(|_| invalid())?;
                    frames.send(&ToChild::AuditAck {
                        execution: bootstrap.execution,
                        sequence: id,
                    })?;
                }
                ToParent::Hello { .. } => return Err(invalid()),
                ToParent::Reduce {
                    sequence: id,
                    revoked,
                } => {
                    if Some(id) != sequence.checked_add(1) {
                        return Err(invalid());
                    }
                    sequence = id;
                    apply(&config, revoked).map_err(|_| invalid())?;
                }
                ToParent::Ask { sequence: id, rule } => {
                    if Some(id) != sequence.checked_add(1) || pending.is_some() {
                        return Err(invalid());
                    }
                    sequence = id;
                    let rule = rule.rule().map_err(|_| invalid())?;
                    let approved = rule.clone();
                    let parent = config.clone();
                    let (sender, receiver) = mpsc::sync_channel(1);
                    thread::Builder::new()
                        .name("scripta-permission-approval".into())
                        .spawn(move || {
                            let _ = sender.send(parent.request_permission(approved));
                        })?;
                    pending = Some((id, rule, receiver));
                }
            }
        }
    }
}

enum Call {
    Ask {
        rule: RuleData,
        reply: mpsc::SyncSender<NativeResult<Choice>>,
    },
    Audit {
        record: super::audit::Record,
        reply: mpsc::SyncSender<NativeResult<()>>,
    },
}
struct Remote {
    sender: mpsc::SyncSender<Call>,
    stop: Arc<AtomicBool>,
}
impl PermissionPrompt for Remote {
    fn request(&self, request: &PermissionPromptRequest) -> NativeResult<Choice> {
        if self.stop.load(Ordering::Acquire) {
            return Err(native());
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Call::Ask {
                rule: RuleData::new(&request.rule)?,
                reply: sender,
            })
            .map_err(|_| native())?;
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(native());
            }
            match receiver.recv_timeout(Duration::from_millis(10)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(native()),
            }
        }
    }
}
impl scr_runtime::PermissionAudit for Remote {
    fn record(&self, event: &scr_runtime::PermissionAuditEvent) -> NativeResult<()> {
        if self.stop.load(Ordering::Acquire) {
            return Err(super::audit::error());
        }
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .send(Call::Audit {
                record: super::audit::Record::new(event)?,
                reply,
            })
            .map_err(|_| super::audit::error())?;
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(super::audit::error());
            }
            match receive.recv_timeout(Duration::from_millis(10)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(super::audit::error()),
            }
        }
    }
}
pub(crate) fn install(bytes: &[u8], options: &mut RuntimeOptions) -> NativeResult<()> {
    if bytes.is_empty() || bytes.len() > scr_web::MAX_EXECUTION_CONTROL_BYTES {
        return Err(native());
    }
    let bootstrap: Bootstrap = serde_json::from_slice(bytes).map_err(|_| native())?;
    if bootstrap.version != 2
        || !bootstrap.address.ip().is_loopback()
        || bootstrap.address.port() == 0
    {
        return Err(native());
    }
    let stream = TcpStream::connect_timeout(&bootstrap.address, Duration::from_secs(2))
        .map_err(|_| native())?;
    let mut frames = Frames::new(stream, MAX).map_err(|_| native())?;
    frames
        .send(&ToParent::Hello {
            execution: bootstrap.execution,
            token: bootstrap.token,
        })
        .map_err(|_| native())?;
    let config = options
        .context
        .permissions
        .clone()
        .without_prompt_service()
        .without_audit_service();
    let manager = config.manager().clone();
    let deadline = Instant::now() + Duration::from_secs(2);
    let revision = loop {
        if Instant::now() >= deadline {
            return Err(native());
        }
        match frames.read::<ToChild>().map_err(|_| native())? {
            Some(ToChild::Update {
                execution,
                revision,
                revoked,
            }) if execution == bootstrap.execution && revision == 1 => {
                apply(&config, revoked)?;
                break revision;
            }
            Some(_) => return Err(native()),
            None => {}
        }
    };
    let cancellation = Arc::new(AtomicBool::new(false));
    options.interrupt_flag = Some(cancellation.clone());
    let (sender, receiver) = mpsc::sync_channel(1);
    let flag = cancellation.clone();
    let auditing = bootstrap.audit;
    thread::Builder::new()
        .name("scripta-permission-child".into())
        .spawn(move || {
            let result = client_loop(
                frames,
                bootstrap.execution,
                revision,
                config,
                receiver,
                flag.clone(),
            );
            if result.is_err() {
                manager.invalidate();
                flag.store(true, Ordering::Release);
            }
        })
        .map_err(|_| native())?;
    options.context.permissions = options
        .context
        .permissions
        .clone()
        .without_audit_service()
        .with_prompt_service(
            Arc::new(Remote {
                sender: sender.clone(),
                stop: cancellation.clone(),
            }),
            Some(cancellation.clone()),
        );
    if auditing {
        options.context.permissions =
            options
                .context
                .permissions
                .clone()
                .with_audit_service(Arc::new(Remote {
                    sender,
                    stop: cancellation,
                }));
    }
    Ok(())
}
fn client_loop(
    mut frames: Frames,
    execution: [u8; 16],
    mut revision: u64,
    config: PermissionConfig,
    receive: mpsc::Receiver<Call>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut count = 0;
    let mut sequence = 0u64;
    let mut pending: Option<(u64, Call)> = None;
    let mut generation = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let current = config.manager().generation().ok_or_else(invalid)?;
        if generation != Some(current) {
            let snapshot = config.manager().snapshot().map_err(|_| invalid())?;
            if snapshot.revocations.len() > count {
                sequence = sequence.checked_add(1).ok_or_else(invalid)?;
                let revoked = snapshot.revocations[count..]
                    .iter()
                    .map(|r| RuleData::new(r).map_err(|_| invalid()))
                    .collect::<io::Result<Vec<_>>>()?;
                frames.send(&ToParent::Reduce { sequence, revoked })?;
                count = snapshot.revocations.len();
            }
            generation = Some(current);
        }
        if pending.is_none() {
            match receive.try_recv() {
                Ok(call) => {
                    sequence = sequence.checked_add(1).ok_or_else(invalid)?;
                    match &call {
                        Call::Ask { rule, .. } => frames.send(&ToParent::Ask {
                            sequence,
                            rule: rule.clone(),
                        })?,
                        Call::Audit { record, .. } => frames.send(&ToParent::Audit {
                            sequence,
                            record: record.clone(),
                        })?,
                    }
                    pending = Some((sequence, call));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(_) => return Err(invalid()),
            }
        }
        if let Some(message) = frames.read::<ToChild>()? {
            match message {
                ToChild::AuditAck {
                    execution: id,
                    sequence: seq,
                } => {
                    let Some((expected, Call::Audit { reply, .. })) = pending.take() else {
                        return Err(invalid());
                    };
                    if id != execution || seq != expected {
                        return Err(invalid());
                    }
                    let _ = reply.send(Ok(()));
                }
                ToChild::Update {
                    execution: id,
                    revision: next,
                    revoked,
                } => {
                    if id != execution || Some(next) != revision.checked_add(1) {
                        return Err(invalid());
                    }
                    apply(&config, revoked).map_err(|_| invalid())?;
                    revision = next;
                }
                ToChild::Answer {
                    execution: id,
                    revision: at,
                    sequence: seq,
                    allowed,
                    category,
                    roots,
                } => {
                    let Some((expected, Call::Ask { reply, .. })) = pending.take() else {
                        return Err(invalid());
                    };
                    if id != execution || at != revision || seq != expected || roots.len() > 1 {
                        return Err(invalid());
                    }
                    let choice = if allowed {
                        let roots = roots
                            .iter()
                            .map(Root::identity)
                            .collect::<NativeResult<Vec<_>>>()
                            .map_err(|_| invalid())?;
                        config
                            .install_permission_roots(&roots)
                            .map_err(|_| invalid())?;
                        if category {
                            Choice::Category
                        } else {
                            Choice::Resource
                        }
                    } else {
                        Choice::Deny
                    };
                    let _ = reply.send(Ok(choice));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
