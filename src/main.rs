use clap::Parser;
use ownership_visualizer::analyzer::OwnershipAnalyzer;
use ownership_visualizer::cli::Cli;
use ownership_visualizer::error::AppError;

fn main() -> Result<(), AppError> {
    let cli = Cli::parse();
    let report = OwnershipAnalyzer::analyze_file(&cli.input)?;

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.render_human());
    }

    Ok(())
}
