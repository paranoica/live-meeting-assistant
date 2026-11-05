//! `virtual-sink` mode: a null sink with the mic and the system output looped into it.

use std::process::Command;
use std::time::Duration;

pub trait Pactl {
    /// Runs `pactl <args>` and returns stdout.
    ///
    /// # Errors
    /// A message when pactl is missing, times out or exits non-zero.
    fn run(&mut self, args: &[&str]) -> Result<String, String>;
}

/// The real `pactl`, with a timeout.
pub struct SystemPactl;

impl Pactl for SystemPactl {
    fn run(&mut self, args: &[&str]) -> Result<String, String> {
        let mut child = Command::new("pactl")
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("pactl {}: {e}", args.join(" ")))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("pactl {}: timed out", args.join(" ")));
                }
                Err(e) => return Err(format!("pactl {}: {e}", args.join(" "))),
            }
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "pactl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

pub struct VirtualSink<P: Pactl> {
    pactl: P,
    sink: String,
    latency_ms: u32,
    loopbacks: Vec<String>,
    null_sink: Option<String>,
}

impl<P: Pactl> VirtualSink<P> {
    pub fn new(pactl: P, sink: &str, latency_ms: u32) -> Self {
        Self { pactl, sink: sink.to_owned(), latency_ms, loopbacks: Vec::new(), null_sink: None }
    }

    /// Builds the mix and returns the sink name to capture the monitor of.
    ///
    /// # Errors
    /// On any failed pactl call; whatever was loaded is unloaded first.
    pub fn start(&mut self) -> Result<String, String> {
        self.cleanup_stale()?;
        let default_sink = self.query("get-default-sink")?;
        if default_sink == self.sink {
            return Err(format!("default sink is {}; refusing to loop it into itself", self.sink));
        }
        let mic = self.query("get-default-source")?;
        let monitor = format!("{default_sink}.monitor");
        let result = self.load_all(&default_sink, &mic, &monitor);
        if result.is_err() {
            self.stop();
        }
        result.map(|()| self.sink.clone())
    }

    fn load_all(&mut self, default_sink: &str, mic: &str, monitor: &str) -> Result<(), String> {
        let id = self.load(&[
            "module-null-sink",
            &format!("sink_name={}", self.sink),
            "sink_properties=device.description=LMA-Mix",
        ])?;
        self.null_sink = Some(id);
        if self.query("get-default-sink")? != default_sink {
            self.pactl.run(&["set-default-sink", default_sink])?;
        }
        for source in [mic, monitor] {
            let id = self.load(&[
                "module-loopback",
                &format!("source={source}"),
                &format!("sink={}", self.sink),
                &format!("latency_msec={}", self.latency_ms),
                "source_dont_move=true",
                "sink_dont_move=true",
            ])?;
            self.loopbacks.push(id);
        }
        Ok(())
    }

    /// Unloads loopbacks first, then the null sink: a loopback orphaned by its sink would be
    /// moved to the speakers and play the mic aloud.
    pub fn stop(&mut self) {
        while let Some(id) = self.loopbacks.pop() {
            if let Err(e) = self.pactl.run(&["unload-module", &id]) {
                tracing::warn!("could not unload loopback {id}: {e}");
            }
        }
        if let Some(id) = self.null_sink.take()
            && let Err(e) = self.pactl.run(&["unload-module", &id])
        {
            tracing::warn!("could not unload null sink {id}: {e}");
        }
    }

    /// Unloads modules a crashed earlier run left on our sink name, loopbacks first.
    ///
    /// # Errors
    /// When the module list cannot be read.
    pub fn cleanup_stale(&mut self) -> Result<(), String> {
        let list = self.pactl.run(&["list", "short", "modules"])?;
        let sink_arg = format!("sink={}", self.sink);
        let name_arg = format!("sink_name={}", self.sink);
        let mut loops = Vec::new();
        let mut sinks = Vec::new();
        for line in list.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 3 {
                continue;
            }
            let args: Vec<&str> = fields[2].split_whitespace().collect();
            match fields[1] {
                "module-loopback" if args.contains(&sink_arg.as_str()) => loops.push(fields[0]),
                "module-null-sink" if args.contains(&name_arg.as_str()) => sinks.push(fields[0]),
                _ => {}
            }
        }
        for id in loops.into_iter().chain(sinks) {
            tracing::info!("unloading stale module {id}");
            self.pactl.run(&["unload-module", id])?;
        }
        Ok(())
    }

    fn query(&mut self, cmd: &str) -> Result<String, String> {
        let v = self.pactl.run(&[cmd])?.trim().to_owned();
        if v.is_empty() { Err(format!("pactl {cmd} returned nothing")) } else { Ok(v) }
    }

    fn load(&mut self, args: &[&str]) -> Result<String, String> {
        let mut full = vec!["load-module"];
        full.extend_from_slice(args);
        let out = self.pactl.run(&full)?.trim().to_owned();
        if out.chars().all(|c| c.is_ascii_digit()) && !out.is_empty() {
            Ok(out)
        } else {
            Err(format!("load-module {} gave no module id: {out:?}", args[0]))
        }
    }
}

impl<P: Pactl> Drop for VirtualSink<P> {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        calls: Vec<Vec<String>>,
        modules: String,
        default_sink: String,
        fail_on: Option<String>,
        steal_default: bool,
        next: u32,
    }

    impl Fake {
        fn new() -> Self {
            Self { default_sink: "speakers".into(), next: 100, ..Default::default() }
        }
        fn unloads(&self) -> Vec<String> {
            self.calls.iter().filter(|c| c[0] == "unload-module").map(|c| c[1].clone()).collect()
        }
        fn loads(&self) -> Vec<Vec<String>> {
            self.calls.iter().filter(|c| c[0] == "load-module").cloned().collect()
        }
    }

    impl Pactl for &mut Fake {
        fn run(&mut self, args: &[&str]) -> Result<String, String> {
            self.calls.push(args.iter().map(|s| (*s).to_owned()).collect());
            let joined = args.join(" ");
            if self.fail_on.as_deref().is_some_and(|f| joined.contains(f)) {
                return Err("Failure: No such entity".into());
            }
            match args {
                ["list", "short", "modules"] => Ok(self.modules.clone()),
                ["get-default-sink"] => Ok(format!("{}\n", self.default_sink)),
                ["get-default-source"] => Ok("usb_mic\n".into()),
                ["set-default-sink", name] => {
                    self.default_sink = (*name).to_owned();
                    Ok(String::new())
                }
                ["load-module", module, ..] => {
                    if *module == "module-null-sink" && self.steal_default {
                        self.default_sink = "lma_mix".into();
                    }
                    self.next += 1;
                    Ok(format!("{}\n", self.next))
                }
                ["unload-module", _] => Ok(String::new()),
                _ => Err(format!("unexpected {joined}")),
            }
        }
    }

    #[test]
    fn start_loops_mic_and_default_monitor_into_the_null_sink() {
        let mut f = Fake::new();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            assert_eq!(vs.start().unwrap(), "lma_mix");
            std::mem::forget(vs);
        }
        let loads = f.loads();
        assert_eq!(loads[0][1], "module-null-sink");
        assert!(loads[0].contains(&"sink_name=lma_mix".to_owned()));
        assert!(loads[1].contains(&"source=usb_mic".to_owned()));
        assert!(loads[2].contains(&"source=speakers.monitor".to_owned()));
        assert!(loads[1..].iter().all(|l| l.contains(&"sink=lma_mix".to_owned())));
    }

    #[test]
    fn drop_unloads_loopbacks_before_the_sink() {
        let mut f = Fake::new();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            vs.start().unwrap();
        }
        assert_eq!(f.unloads(), vec!["103", "102", "101"]);
    }

    #[test]
    fn stop_twice_unloads_once_and_stop_before_start_does_nothing() {
        let mut f = Fake::new();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            vs.stop();
            vs.start().unwrap();
            vs.stop();
            vs.stop();
        }
        assert_eq!(f.unloads().len(), 3);
    }

    #[test]
    fn stale_modules_go_first_loopbacks_before_sink_and_only_ours() {
        let mut f = Fake::new();
        f.modules = "11\tmodule-null-sink\tsink_name=lma_mix sink_properties=x\n\
                     12\tmodule-loopback\tsource=usb_mic sink=lma_mix latency_msec=20\n\
                     13\tmodule-loopback\tsource=a sink=lma_mix_other\n\
                     14\tmodule-null-sink\tsink_name=lma_mix2\n\
                     15\tmodule-alsa-card\tdevice_id=0\n\
                     garbage line\n"
            .into();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            vs.start().unwrap();
            std::mem::forget(vs);
        }
        assert_eq!(f.unloads(), vec!["12", "11"]);
        let first_load = f.calls.iter().position(|c| c[0] == "load-module").unwrap();
        let last_unload = f.calls.iter().rposition(|c| c[0] == "unload-module").unwrap();
        assert!(last_unload < first_load);
    }

    #[test]
    fn default_sink_is_restored_when_the_null_sink_takes_it() {
        let mut f = Fake::new();
        f.steal_default = true;
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            vs.start().unwrap();
            std::mem::forget(vs);
        }
        assert!(f.calls.contains(&vec!["set-default-sink".into(), "speakers".into()]));
        assert_eq!(f.default_sink, "speakers");
    }

    #[test]
    fn default_sink_untouched_when_unchanged() {
        let mut f = Fake::new();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            vs.start().unwrap();
            std::mem::forget(vs);
        }
        assert!(!f.calls.iter().any(|c| c[0] == "set-default-sink"));
    }

    #[test]
    fn refuses_when_our_sink_is_the_default() {
        let mut f = Fake::new();
        f.default_sink = "lma_mix".into();
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            assert!(vs.start().unwrap_err().contains("refusing"));
        }
        assert!(f.loads().is_empty());
    }

    #[test]
    fn failure_midway_unloads_what_was_loaded() {
        let mut f = Fake::new();
        f.fail_on = Some("source=speakers.monitor".into());
        {
            let mut vs = VirtualSink::new(&mut f, "lma_mix", 20);
            assert!(vs.start().is_err());
            std::mem::forget(vs);
        }
        assert_eq!(f.unloads(), vec!["102", "101"]);
    }
}
