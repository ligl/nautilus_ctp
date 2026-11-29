fn main() -> anyhow::Result<()> {
    nautilus_ctp_tts_probe::localctp::run(std::env::args().skip(1).collect())
}
