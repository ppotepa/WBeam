//! The streamer process: which program, with what arguments, and its pipes.

use super::*;

/// Write the data rates to the streamer as they come.
async fn write_rates(mut streamer: ChildStdin, mut rates: mpsc::UnboundedReceiver<u32>) {
    // From this line on the streamer ends with its input, so with the service.
    if streamer.write_all(b"attached\n").await.is_err() {
        return;
    }
    while let Some(kbps) = rates.recv().await {
        if streamer.write_all(format!("bitrate {kbps}\n").as_bytes()).await.is_err() {
            return;
        }
    }
}

impl DaemonCore {
    #[cfg(windows)]
    pub(crate) fn rust_streamer_bin_path(&self) -> Result<PathBuf, CoreError> {
        let configured = wbeam_setting(&self.settings, "WBEAM_RUST_STREAMER_BIN").map(PathBuf::from);
        let path = proc::windows_streamer_bin(&self.root, configured.as_deref());
        if path.is_file() {
            return Ok(path);
        }
        Err(CoreError::Spawn(format!(
            "Windows streamer not found at {}; place wbeamd-streamer.exe beside the daemon or set WBEAM_RUST_STREAMER_BIN",
            path.display()
        )))
    }

    #[cfg(not(windows))]
    /// The streamer of an installed package is in `<root>/bin`, the one of a
    /// source checkout in its build directory.
    pub(crate) fn rust_streamer_bin_path(&self) -> Result<PathBuf, CoreError> {
        let installed = self.root.join("bin/wbeamd-streamer");
        let built = self.root.join("host/rust/target/release/wbeamd-streamer");
        let streamer = match wbeam_setting(&self.settings, "WBEAM_RUST_STREAMER_BIN") {
            Some(path) => PathBuf::from(path),
            None if installed.exists() => installed.clone(),
            None => built.clone(),
        };
        if streamer.exists() {
            return Ok(streamer);
        }
        Err(CoreError::Spawn(format!(
            "The WayBeam streamer was not found at {} (looked in {} and {}). \
             Install WayBeam again, or in a source checkout run `./waybeam host build`.",
            streamer.display(),
            installed.display(),
            built.display()
        )))
    }

    /// File for the portal token that lets a restart skip the consent dialog.
    /// A token for a virtual display is useless for a monitor and vice versa.
    #[cfg(not(windows))]
    pub(crate) fn restore_token_file(&self, virtual_source: bool) -> PathBuf {
        let session_suffix = self
            .target_serial
            .as_deref()
            .unwrap_or("default")
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let source = if virtual_source { "virtual" } else { "monitor" };
        user_state_dir()
            .or_else(user_runtime_dir)
            .unwrap_or_else(|| self.root.join("host/rust/config"))
            .join(format!(
                "portal-restore-token-{session_suffix}-{}-{source}",
                self.stream_port
            ))
    }

    pub(crate) fn build_streamer_command(
        &self,
        rust_streamer_bin: PathBuf,
        cfg: &ActiveConfig,
        launch_size: &str,
        dpi: Option<u32>,
        capture_backend: &str,
        #[cfg(not(windows))] wayland_virtual_source: bool,
        #[cfg(not(windows))] restore_token_file: &Path,
    ) -> Command {
        let mut cmd = Command::new(rust_streamer_bin);
        #[cfg(windows)]
        {
            cmd.creation_flags(proc::CREATE_NO_WINDOW);
            cmd.kill_on_drop(true);
        }
        cmd.arg("--capture-backend")
            .arg(match capture_backend {
                "wayland_portal" => "wayland-portal",
                "evdi" => "evdi",
                "gnome" => "gnome",
                "kde" => "kde",
                "wlroots" => "wlroots",
                #[cfg(windows)]
                "windows" => "windows",
                _ => "auto",
            })
            .arg("--port")
            .arg(self.stream_port.to_string())
            .arg("--encoder")
            .arg(&cfg.encoder)
            .arg("--cursor-mode")
            .arg(&cfg.cursor_mode)
            .arg("--size")
            .arg(launch_size)
            .arg("--fps")
            .arg(cfg.fps.to_string())
            .arg("--bitrate-kbps")
            .arg(cfg.bitrate_kbps.to_string());
        #[cfg(not(windows))]
        cmd.arg("--restore-token-file")
            .arg(restore_token_file)
            .arg("--portal-persist-mode")
            .arg("2")
            .arg("--wayland-source-type")
            .arg(if wayland_virtual_source {
                "virtual"
            } else {
                "monitor"
            });
        if let Some(dpi) = dpi {
            cmd.arg("--dpi").arg(dpi.to_string());
        }
        #[cfg(not(windows))]
        infra::session_env::SessionEnv::read().hand_to(cmd.as_std_mut());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    pub(crate) async fn spawn_stream_child(&self, run_id: u64, mut cmd: Command) -> Result<(), CoreError> {
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let err = CoreError::Spawn(err.to_string());
                self.mark_start_failed(err.to_string()).await;
                return Err(err);
            }
        };

        #[cfg(windows)]
        let job = match proc::windows_job::own_streamer(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill().await;
                let error = CoreError::Spawn(format!("Create streamer job: {error}"));
                self.mark_start_failed(error.to_string()).await;
                return Err(error);
            }
        };

        let pid = if let Some(pid) = child.id() {
            pid
        } else {
            let err = CoreError::Spawn("child process has no pid".to_string());
            self.mark_start_failed(err.to_string()).await;
            return Err(err);
        };

        let mut inner = self.inner.lock().await;
        if inner.run_id != run_id || inner.state != STATE_STARTING {
            // Tracking this child would overwrite the pid of the current run.
            drop(inner);
            warn!(run_id, pid, "run was superseded; killing its stream process");
            let _ = child.kill().await;
            return Err(CoreError::StartCancelled);
        }
        let pipe_readers = self.spawn_stream_pipe_readers(run_id, &mut child);
        inner.rate_to_streamer = child.stdin.take().map(|stdin| {
            let (rates, receiver) = mpsc::unbounded_channel();
            tokio::spawn(write_rates(stdin, receiver));
            rates
        });
        #[cfg(windows)]
        let (child_stop, stop_requested, exited) = proc::ChildStop::new();
        #[cfg(windows)]
        {
            inner.child_stop = Some(child_stop);
        }
        inner.current_pid = Some(pid);
        // The start timeout covers the streamer, not the preparations before it.
        inner.run_started_at = Some(Instant::now());
        inner.pipe_reader_handles = pipe_readers.iter().map(|h| h.abort_handle()).collect();
        drop(inner);
        info!(run_id, pid, "stream process started");

        let exit_tx = self.exit_tx.clone();
        tokio::spawn(async move {
            #[cfg(windows)]
            let exit = proc::ChildStop::wait(&mut child, stop_requested, exited).await;
            #[cfg(windows)]
            drop(job);
            #[cfg(not(windows))]
            let exit = child.wait().await;
            let exit_code = exit
                .ok()
                .and_then(|status| status.code())
                .unwrap_or(-1);
            // The line that explains the exit is the last one written.
            let _ = tokio::time::timeout(PIPE_DRAIN_TIMEOUT, async {
                for reader in pipe_readers {
                    let _ = reader.await;
                }
            })
            .await;
            let _ = exit_tx.send((run_id, exit_code));
        });
        Ok(())
    }

    fn spawn_stream_pipe_readers(
        &self,
        run_id: u64,
        child: &mut tokio::process::Child,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let mut pipe_handles: Vec<tokio::task::JoinHandle<()>> = Vec::with_capacity(2);
        if let Some(stdout) = child.stdout.take() {
            let core = self.clone();
            pipe_handles.push(tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if is_periodic_status_line(&line) {
                        debug!(run_id, "stream: {line}");
                    } else if !line.starts_with("WBEAM_EVENT:") {
                        info!(run_id, "stream: {line}");
                    }
                    core.on_stream_output(run_id, &line).await;
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let core = self.clone();
            pipe_handles.push(tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.starts_with("WBEAM_EVENT:") {
                        warn!(run_id, "stream: {line}");
                    }
                    core.on_stream_output(run_id, &line).await;
                }
            }));
        }
        pipe_handles
    }
}
