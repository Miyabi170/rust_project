use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "ownership-visualizer",
    version,
    about = "Rust 所有权分析器"
)]
pub struct Cli {
    pub input: PathBuf,
    #[arg(long)]
    pub json: bool,
}
