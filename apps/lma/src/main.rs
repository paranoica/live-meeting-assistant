mod app;
pub(crate) use lma_core::{
    bench, config, context, control, gnome_keys, hub, i18n, llm, local, md, portal, presets,
    session, settings, setup, stt, transcript,
};
#[cfg(any(test, feature = "whisper"))]
pub(crate) use lma_platform::secrets as keys;
mod overlay;
#[cfg(any(test, feature = "whisper"))]
mod x11;

use std::path::PathBuf;
use std::process::ExitCode;

use config::Config;
use control::Command;

const HELP: &str = "\
lma — Live Meeting Assistant

USAGE:
    lma run [--config PATH] [--no-overlay] [--no-web]
    lma ask | solve | toggle | focus | record | auto | clear | url | status | quit
    lma question [TEXT]   ask the model TEXT, or open the window to type it in
    lma summary           sum up the meeting so far, into the session's summary.md too
    lma retranscribe DIR  re-recognise a session's recording into a clean transcript
    lma zoom-in | zoom-out | opacity-up | opacity-down | settings | reset-view
    lma init-config [--force]
    lma check-config [--config PATH]
    lma setup
    lma setup-keys | unset-keys  [--config PATH]

COMMANDS:
    run           start listening; Ctrl+C or `lma quit` stops it
    ask           hint: send the transcript (and a screenshot) to the LLM now
    solve         solve the task on the screen (screenshot first, transcript as context)
    toggle        show or hide the overlay
    focus         make the overlay clickable and draggable, or click-through again
    record        pause or resume listening; paused, the microphone is released
    auto          answer by itself when someone asks a question (needs real speech
                  recognition)
    clear         start a new conversation: drop the answers the model remembers
    zoom-in, zoom-out         make the overlay bigger or smaller
    opacity-up, opacity-down  make the overlay more opaque or more transparent
    settings      open the config file
    reset-view    put the overlay back: configured size, place, zoom and opacity
    url           print the phone page address
    status        one-line state of the running instance
    quit          stop the running instance
    init-config   write the example config to ~/.config/sidepanel/config.toml
    check-config  parse the config and list the providers that have keys
    setup         once per user: install the desktop entry the portals need and allow
                  LMA to take screenshots without a dialog
    setup-keys    write LMA's shortcuts as GNOME custom keybindings (each runs
                  `lma <action>`); rebindable in Settings → Keyboard. Use with
                  `[hotkeys] portal = false`
    unset-keys    remove the GNOME shortcuts `setup-keys` wrote

ENVIRONMENT:
    ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY, DEEPSEEK_API_KEY  (as named in the config)
    RUST_LOG      log filter, default `lma=info`
";

fn main() -> ExitCode {
    if let Some(code) = lma_core::context::pdf_text_cli() {
        return code;
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("lma=info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    #[cfg(feature = "whisper")]
    stt::worker::remember_exe();

    config::migrate_brand_dirs();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lma: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(args: &[String]) -> anyhow::Result<()> {
    let (cmd, rest) = args.split_first().map_or(("help", &[][..]), |(c, r)| (c.as_str(), r));
    match cmd {
        "run" => {
            let flags = Flags::parse(rest, &["--no-overlay", "--no-web"])?;
            let config_path = flags.config_path();
            let base = Config::load(&config_path)?;
            let settings_path = settings::Settings::path(&config_path);
            let config = match settings::Settings::load(&settings_path).merged(&base) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("lma: {} ignored: {e:#}", settings_path.display());
                    base.clone()
                }
            };
            app::run(app::Options {
                config,
                base,
                config_path,
                overlay: !flags.has("--no-overlay"),
                web: !flags.has("--no-web"),
                page: tokio::sync::watch::channel(Default::default()).0,
            })
        }
        "init-config" => {
            let flags = Flags::parse(rest, &["--force"])?;
            let path = flags.config_path();
            anyhow::ensure!(
                flags.has("--force") || !path.exists(),
                "{} exists; pass --force to overwrite",
                path.display()
            );
            std::fs::create_dir_all(path.parent().expect("config has a parent"))?;
            std::fs::write(&path, config::EXAMPLE)?;
            println!("wrote {}", path.display());
            Ok(())
        }
        "check-config" => {
            let flags = Flags::parse(rest, &[])?;
            let path = flags.config_path();
            let cfg = Config::load(&path)?;
            println!("{}: ok (audio: {:?})", path.display(), cfg.audio.source);
            #[cfg(feature = "whisper")]
            for g in stt::whisper::gpus() {
                let kind = if g.integrated { ", built in" } else { "" };
                println!("  gpu {}: {}{kind}, {} MB free", g.index, g.name, g.free >> 20);
            }
            let vars: Vec<String> =
                cfg.llm.providers.iter().filter_map(|p| p.api_key_env.clone()).collect();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            rt.block_on(keys::load(&vars, std::time::Duration::from_secs(5)));
            for p in cfg.ordered_providers()? {
                let from = p.api_key_env.as_deref().map(keys::source);
                let key = match llm::resolve_key(&p) {
                    Ok(Some(_)) if from == Some(keys::Source::Keyring) => {
                        "key set (keyring)".to_owned()
                    }
                    Ok(Some(_)) => "key set (environment)".to_owned(),
                    Ok(None) => "no key needed".to_owned(),
                    Err(e) => format!("skipped: {e}"),
                };
                println!("  {:<10} {:?} {:<28} images={} {key}", p.name, p.kind, p.model, p.images);
            }
            Ok(())
        }
        "setup" => {
            anyhow::ensure!(rest.is_empty(), "`lma setup` takes no arguments");
            setup()
        }
        "setup-keys" => {
            let flags = Flags::parse(rest, &[])?;
            let cfg = Config::load(&flags.config_path())?;
            let written = gnome_keys::apply(&cfg)?;
            for e in &written {
                println!("ok    {:<22} {:<16} {}", e.accel, e.command, e.name);
            }
            println!(
                "\nwrote {} GNOME shortcut(s). Set `[hotkeys] portal = false` in the config so \
                 they do not double-fire with the portal; rebind them in Settings → Keyboard, or \
                 undo with `lma unset-keys`.",
                written.len()
            );
            Ok(())
        }
        "unset-keys" => {
            let flags = Flags::parse(rest, &[])?;
            let cfg = Config::load(&flags.config_path())?;
            let n = gnome_keys::clear(&cfg)?;
            println!("removed {n} LMA GNOME shortcut(s).");
            Ok(())
        }
        #[cfg(feature = "whisper")]
        "retranscribe" => {
            let dir = rest.first().map(PathBuf::from).ok_or_else(|| {
                anyhow::anyhow!("which session folder? e.g. ~/.local/share/lma/sessions/<date>")
            })?;
            let cfg = config::Config::load(&Flags::parse(&rest[1..], &[])?.config_path())?;
            session::retranscribe(&dir, &cfg.stt, |p| println!("{:.0}%", p * 100.0))?;
            println!("done: {}", dir.join("transcript.md").display());
            Ok(())
        }
        #[cfg(feature = "whisper")]
        "bench-stt" => bench_stt(rest),
        "score-stt" => {
            let clips = rest.first().map(PathBuf::from).ok_or_else(|| {
                anyhow::anyhow!(
                    "usage: lma score-stt <clips-dir> [refs-dir] (refs default to clips-dir)"
                )
            })?;
            let texts = rest.get(1).map(PathBuf::from).unwrap_or_else(|| clips.clone());
            bench::score(&clips, &texts)
        }
        #[cfg(feature = "whisper")]
        "stt-worker" => stt::worker::serve(),

        "gpus" => {
            #[cfg(feature = "whisper")]
            println!("{}", stt::whisper::gpus().len());
            #[cfg(not(feature = "whisper"))]
            println!("0");
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(())
        }
        "--version" | "-V" => {
            println!("lma {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "question" if !rest.is_empty() => {
            let command = Command::question(&rest.join(" "))
                .ok_or_else(|| anyhow::anyhow!("the question is empty"))?;
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            let reply = rt.block_on(control::send(&control::socket_path()?, command))?;
            println!("{reply}");
            anyhow::ensure!(!reply.starts_with("err"), "the running instance refused");
            Ok(())
        }
        other => {
            let command = Command::parse(other)
                .ok_or_else(|| anyhow::anyhow!("unknown command {other:?}; see `lma help`"))?;
            anyhow::ensure!(rest.is_empty(), "`lma {other}` takes no arguments");
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            let reply = rt.block_on(control::send(&control::socket_path()?, command))?;
            println!("{reply}");
            anyhow::ensure!(!reply.starts_with("err"), "the running instance refused");
            Ok(())
        }
    }
}

#[cfg(feature = "whisper")]
fn bench_stt(args: &[String]) -> anyhow::Result<()> {
    let models = config::Config::data_dir().join("models");
    let mut o = bench::Options {
        dir: PathBuf::new(),
        texts: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bench/texts"),
        model: models.join("ggml-large-v3-turbo-q5_0.bin"),
        detector: stt::detector_path(),
        vad: models.join("ggml-silero-v5.1.2.bin"),
        gpu: true,
        language: "auto".into(),
        vocabulary: stt::vocabulary(&["it".into(), "med".into()], ""),
        engine: "whisper".into(),
        cut: "offline".into(),
        threads: 4,
        vad_tune: lma_core::audio::VadTune::default(),
    };
    let mut it = args.iter();
    let mut dir = None;
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| anyhow::anyhow!("{a} needs a value"));
        match a.as_str() {
            "--model" => o.model = PathBuf::from(value()?),
            "--detect" => o.detector = Some(PathBuf::from(value()?)),
            "--no-detect" => o.detector = None,
            "--texts" => o.texts = PathBuf::from(value()?),
            "--lang" => o.language = value()?,
            "--cpu" => o.gpu = false,
            "--no-vocab" => o.vocabulary.clear(),
            "--prompt" => o.vocabulary = value()?,
            "--dicts" => {
                let list: Vec<String> = value()?.split(',').map(str::to_owned).collect();
                o.vocabulary = stt::vocabulary(&list, "");
            }
            "--engine" => o.engine = value()?,
            "--threads" => o.threads = value()?.parse()?,
            "--cut" => o.cut = value()?,
            "--vad-threshold" => o.vad_tune.threshold = value()?.parse()?,
            "--vad-min-silence" => o.vad_tune.min_silence = value()?.parse()?,
            "--vad-min-speech" => o.vad_tune.min_speech = value()?.parse()?,
            "--vad-max-speech" => o.vad_tune.max_speech = value()?.parse()?,
            "--vad-pad" => o.vad_tune.pad_secs = value()?.parse()?,
            _ if a.starts_with("--") => anyhow::bail!("unknown flag {a}"),
            _ => dir = Some(PathBuf::from(a)),
        }
    }
    o.dir = dir.ok_or_else(|| anyhow::anyhow!("which directory of .wav files?"))?;
    match o.engine.as_str() {
        "online" | "nemotron" => bench::run_online(&o),
        _ => bench::run(&o),
    }
}

fn setup() -> anyhow::Result<()> {
    let mut failed = 0;
    match portal::ensure_desktop_file() {
        Ok(desktop) => println!("ok    desktop entry: {}", desktop.display()),
        Err(e) => {
            failed += 1;
            println!("FAIL  desktop entry: {e:#}");
        }
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    match rt.block_on(portal::grant_screenshot()) {
        Ok(()) => println!(
            "ok    screenshots allowed for {} (undo: gdbus call --session --dest \
             org.freedesktop.impl.portal.PermissionStore --object-path \
             /org/freedesktop/impl/portal/PermissionStore --method \
             org.freedesktop.impl.portal.PermissionStore.DeletePermission screenshot screenshot {})",
            portal::APP_ID,
            portal::APP_ID
        ),
        Err(e) => {
            failed += 1;
            println!("FAIL  screenshot permission: {e:#}; Solve will ask each time");
        }
    }
    let dir = setup::models_dir();
    let client = reqwest::Client::new();
    for m in setup::MODELS {
        if setup::installed(&dir, m) {
            println!("ok    {}", m.what_en);
            continue;
        }
        println!("get   {} ({} MB)", m.what_en, m.bytes >> 20);
        let mut shown = 0;
        let got = rt.block_on(setup::fetch(&client, &dir, m, m.url, |done, total| {
            let pct = done * 100 / total.max(1);
            if pct >= shown + 10 {
                shown = pct - pct % 10;
                println!("      {pct}%");
            }
        }));
        match got {
            Ok(()) => println!("ok    {}", m.what_en),
            Err(e) => {
                failed += 1;
                println!("FAIL  {}: {e:#}; run `lma setup` again to go on", m.what_en);
            }
        }
    }
    for c in setup::checks() {
        if c.ok {
            println!("ok    {}", c.en);
        } else {
            println!("note  {}: {}", c.en, c.fix);
        }
    }
    anyhow::ensure!(failed == 0, "{failed} step(s) failed; LMA runs with what is there");
    Ok(())
}

struct Flags {
    config: Option<PathBuf>,
    set: Vec<String>,
}

impl Flags {
    fn parse(args: &[String], known: &[&str]) -> anyhow::Result<Self> {
        let mut config = None;
        let mut set = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--config" {
                let p = it.next().ok_or_else(|| anyhow::anyhow!("--config needs a path"))?;
                config = Some(PathBuf::from(p));
            } else if known.contains(&a.as_str()) {
                set.push(a.clone());
            } else {
                anyhow::bail!("unknown option {a:?}");
            }
        }
        Ok(Self { config, set })
    }

    fn has(&self, flag: &str) -> bool {
        self.set.iter().any(|f| f == flag)
    }

    fn config_path(&self) -> PathBuf {
        self.config.clone().unwrap_or_else(Config::default_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn flags_accept_known_and_reject_unknown() {
        let f = Flags::parse(&s(&["--no-web", "--config", "/tmp/x.toml"]), &["--no-web"]).unwrap();
        assert!(f.has("--no-web"));
        assert!(!f.has("--no-overlay"));
        assert_eq!(f.config_path(), PathBuf::from("/tmp/x.toml"));
        assert!(Flags::parse(&s(&["--bogus"]), &["--no-web"]).is_err());
        assert!(Flags::parse(&s(&["--config"]), &[]).is_err());
    }

    #[test]
    fn unknown_command_is_an_error_and_help_is_not() {
        assert!(dispatch(&s(&["frobnicate"])).is_err());
        assert!(dispatch(&s(&["help"])).is_ok());
        assert!(dispatch(&s(&["ask", "extra"])).is_err());
    }
}
