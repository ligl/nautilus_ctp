fn main() -> anyhow::Result<()> {
    nautilus_ctp_capture::simnow::run(std::env::args().skip(1).collect())
}
