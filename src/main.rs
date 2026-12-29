use clap::{Parser, Subcommand, ValueEnum};
use d2f::{
    CompressionMode, EncodeOptions, ReedSolomonConfig, Result, decode_dir,
    encode_file_with_options, inspect_dir,
};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "d2f",
    version,
    about = "Store file bytes in zero-byte filenames"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CompressionArg {
    Adaptive,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Encode one regular file into a new directory of zero-byte files.
    Encode {
        input: PathBuf,
        output_dir: PathBuf,
        #[arg(long)]
        dry_run: bool,
        /// Try zstd level 3 and use it only when the total zero-byte file count falls.
        #[arg(long, conflicts_with = "compression")]
        compress: bool,
        /// Optional compression policy.
        #[arg(long, value_enum)]
        compression: Option<CompressionArg>,
        /// Reed-Solomon data and parity shards, for example 8:2.
        #[arg(long, value_parser = parse_redundancy)]
        redundancy: Option<ReedSolomonConfig>,
    },
    /// Inspect one D2F2 data set using only its filenames.
    Inspect { directory: PathBuf },
    /// Reconstruct and verify a data set at an explicit output path.
    Decode { directory: PathBuf, output: PathBuf },
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Encode {
            input,
            output_dir,
            dry_run,
            compress,
            compression,
            redundancy,
        } => {
            let summary = encode_file_with_options(
                &input,
                &output_dir,
                EncodeOptions {
                    dry_run,
                    compression: if compress || compression.is_some() {
                        CompressionMode::Adaptive
                    } else {
                        CompressionMode::Off
                    },
                    reed_solomon: redundancy,
                },
            )?;
            let rate = rate(summary.original_bytes, summary.elapsed);
            if summary.dry_run {
                println!(
                    "Would encode {} bytes into {} zero-byte files.",
                    summary.original_bytes, summary.file_count
                );
                println!(
                    "Stored bytes: {} ({})",
                    summary.stored_bytes,
                    if summary.codec == 1 { "zstd" } else { "raw" }
                );
                println!("Parity blocks: {}", summary.parity_blocks);
                println!("Dataset ID: {}", summary.dataset_id);
                println!("Output directory: {}", output_dir.display());
                println!("Planning read: {}", duration(summary.elapsed));
                println!("Read rate: {rate}");
            } else {
                println!(
                    "Encoded {} bytes into {} zero-byte files.",
                    summary.original_bytes, summary.file_count
                );
                println!(
                    "Stored bytes: {} ({})",
                    summary.stored_bytes,
                    if summary.codec == 1 { "zstd" } else { "raw" }
                );
                println!("Parity blocks: {}", summary.parity_blocks);
                println!("Dataset ID: {}", summary.dataset_id);
                println!("Output directory: {}", output_dir.display());
                println!("Elapsed: {}", duration(summary.elapsed));
                println!("Read rate: {rate}");
            }
        }
        Command::Inspect { directory } => {
            let inspection = inspect_dir(&directory)?;
            println!("Dataset ID: {}", inspection.dataset_id);
            if let Some(name) = inspection.original_name.as_deref() {
                println!("Original name: {name:?}");
            } else {
                println!("Original name: unavailable (metadata incomplete or invalid)");
            }
            if let Some(size) = inspection.original_size {
                println!("Original size: {size} bytes");
            } else {
                println!("Original size: unavailable (metadata incomplete or invalid)");
            }
            if let Some(size) = inspection.stored_size {
                println!("Stored size: {size} bytes");
            }
            print_stats("Metadata", &inspection.metadata_blocks);
            print_stats("Data", &inspection.data_blocks);
            print_stats("Parity", &inspection.parity_blocks);
            if let Some(codec) = inspection.codec {
                println!("Codec: {}", if codec == 1 { "zstd" } else { "raw" });
            }
            if inspection.unrelated_entries > 0 {
                println!(
                    "Unrelated directory entries: {}",
                    inspection.unrelated_entries
                );
            }
            if inspection.is_complete() {
                println!("Status: complete");
            } else {
                println!("Status: incomplete");
            }
            for issue in &inspection.issues {
                println!("Issue: {issue}");
            }
        }
        Command::Decode { directory, output } => {
            let summary = decode_dir(&directory, &output)?;
            println!(
                "Restored {} bytes to {}.",
                summary.original_bytes,
                summary.output_path.display()
            );
            println!("Elapsed: {}", duration(summary.elapsed));
            println!(
                "Verified throughput: {}",
                rate(summary.original_bytes, summary.elapsed)
            );
        }
    }
    Ok(())
}

fn parse_redundancy(value: &str) -> std::result::Result<ReedSolomonConfig, String> {
    let (k, m) = value
        .split_once(':')
        .ok_or_else(|| "expected K:M".to_owned())?;
    if m.contains(':') {
        return Err("expected K:M".to_owned());
    }
    let data_shards = k
        .parse::<u16>()
        .map_err(|_| "K must be an integer from 1 to 254".to_owned())?;
    let parity_shards = m
        .parse::<u16>()
        .map_err(|_| "M must be an integer from 1 to 254".to_owned())?;
    if data_shards == 0
        || parity_shards == 0
        || u32::from(data_shards) + u32::from(parity_shards) > 255
    {
        return Err("K and M must be positive and K + M must be at most 255".to_owned());
    }
    Ok(ReedSolomonConfig {
        data_shards,
        parity_shards,
    })
}

fn print_stats(label: &str, stats: &d2f::BlockStats) {
    match stats.total {
        Some(total) => {
            println!(
                "{label} blocks: {} present / {total} total; {} missing; {} duplicate",
                stats.present,
                stats.missing.unwrap_or(0),
                stats.duplicates
            );
            if !stats.missing_ranges.is_empty() {
                let ranges = stats
                    .missing_ranges
                    .iter()
                    .map(|(start, end)| {
                        if start == end {
                            start.to_string()
                        } else {
                            format!("{start}-{end}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("  Missing sequence sample: {ranges}");
            }
            if stats.more_missing_ranges {
                println!("  Additional missing ranges omitted from the sample.");
            }
        }
        None => println!("{label} blocks: total unknown"),
    }
}

fn rate(bytes: u64, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return "not measurable".to_owned();
    }
    let mib_per_second = bytes as f64 / (1024.0 * 1024.0) / seconds;
    format!("{mib_per_second:.2} MiB/s")
}

fn duration(duration: Duration) -> String {
    format!("{:.3} s", duration.as_secs_f64())
}
