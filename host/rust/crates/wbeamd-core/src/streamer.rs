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

    fn streamer_binary_missing_evdi_feature(path: &Path) -> Result<bool, CoreError> {
        let bytes = std::fs::read(path).map_err(|err| {
            CoreError::Spawn(format!(
                "failed to inspect streamer binary '{}': {err}",
                path.display()
            ))
        })?;
        Ok(contains_subslice(
            &bytes,
            EVDI_FEATURE_MISSING_MARKER.as_bytes(),
        ))
    }

    fn summarize_command_output(output: &std::process::Output) -> String {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            return stderr;
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !stdout.is_empty() {
            return stdout;
        }
        format!("exit status {:?}", output.status.code())
    }

    async fn rebuild_streamer_with_evdi_feature(&self, rust_streamer_bin: &Path) -> Result<(), CoreError> {
        let manifest_path = self.root.join("host/rust/Cargo.toml");
        if !manifest_path.exists() {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' lacks evdi support and manifest '{}' is missing for auto-rebuild",
                rust_streamer_bin.display(),
                manifest_path.display()
            )));
        }

        info!(
            streamer = %rust_streamer_bin.display(),
            manifest = %manifest_path.display(),
            "evdi backend requested with non-evdi streamer; rebuilding with evdi feature"
        );
        let output = Command::new("cargo")
            .arg("build")
            .arg("--release")
            .arg("-p")
            .arg("wbeamd-streamer")
            .arg("--no-default-features")
            .arg("--features")
            .arg("evdi")
            .arg("--manifest-path")
            .arg(&manifest_path)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|err| {
                CoreError::Spawn(format!(
                    "failed to run cargo for evdi streamer rebuild: {err}"
                ))
            })?;
        if !output.status.success() {
            return Err(CoreError::Spawn(format!(
                "failed to rebuild evdi-enabled streamer: {}",
                Self::summarize_command_output(&output)
            )));
        }
        Ok(())
    }

    pub(crate) async fn ensure_streamer_supports_capture_backend(
        &self,
        rust_streamer_bin: &Path,
        capture_backend: &str,
    ) -> Result<(), CoreError> {
        if capture_backend != "evdi" {
            return Ok(());
        }
        if !Self::streamer_binary_missing_evdi_feature(rust_streamer_bin)? {
            return Ok(());
        }

        let default_streamer_bin = self.root.join("host/rust/target/release/wbeamd-streamer");
        if rust_streamer_bin != default_streamer_bin {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' was built without evdi support. Rebuild that binary with `cargo build --release -p wbeamd-streamer --no-default-features --features evdi` or point WBEAM_RUST_STREAMER_BIN to an evdi-enabled binary.",
                rust_streamer_bin.display()
            )));
        }

        self.rebuild_streamer_with_evdi_feature(rust_streamer_bin)
            .await?;
        if Self::streamer_binary_missing_evdi_feature(rust_streamer_bin)? {
            return Err(CoreError::Spawn(format!(
                "capture_backend=evdi requested, but streamer '{}' still lacks evdi support after rebuild",
                rust_streamer_bin.display()
            )));
        }
        Ok(())
    }

    /// File for the portal token that lets a restart skip the consent dialog.
    /// A token for a virtual display is useless for a monitor and vice versa.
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
        wayland_virtual_source: bool,
        restore_token_file: &Path,
    ) -> Command {
        let mut cmd = Command::new(rust_streamer_bin);
        cmd.arg("--capture-backend")
            .arg(match capture_backend {
                "wayland_portal" => "wayland-portal",
                "evdi" => "evdi",
                "gnome" => "gnome",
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
            .arg(cfg.bitrate_kbps.to_string())
            .arg("--restore-token-file")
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
        cmd.env_remove("WBEAM_OVERLAY_TEXT_FILE");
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
        inner.current_pid = Some(pid);
        // The start timeout covers the streamer, not the preparations before it.
        inner.run_started_at = Some(Instant::now());
        inner.pipe_reader_handles = pipe_readers.iter().map(|h| h.abort_handle()).collect();
        drop(inner);
        info!(run_id, pid, "stream process started");

        let exit_tx = self.exit_tx.clone();
        tokio::spawn(async move {
            let exit_code = child
                .wait()
                .await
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
