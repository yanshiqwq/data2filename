// Build: rustc -O scripts/create.rs -o create
// Run: ./create path/to/prebuilt-box
// Use a private benchmark workspace. Never remove the input or recurse.
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn names(dir: &Path) -> io::Result<Vec<OsString>> {
    if !fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Err(io::Error::other("expected a real directory"));
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if !meta.is_file() || meta.len() != 0 {
            return Err(io::Error::other(format!(
                "not a regular 0 B file: {:?}",
                entry.path()
            )));
        }
        names.push(entry.file_name());
    }
    names.sort_unstable();
    Ok(names)
}

fn trial(dir: &Path, source: &[OsString], workers: usize) -> io::Result<f64> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?; // Exclusive. Never reuse an existing directory.
    let create = |slice: &[OsString]| -> io::Result<()> {
        for name in slice {
            drop(File::create_new(dir.join(name))?);
        }
        Ok(())
    };
    let start = Instant::now();
    let result = if workers == 1 {
        create(source)
    } else {
        thread::scope(|scope| {
            let mut threads = Vec::with_capacity(workers);
            for i in 0..workers {
                let range = i * source.len() / workers..(i + 1) * source.len() / workers;
                let part = &source[range];
                threads.push(scope.spawn(move || create(part)));
            }
            for handle in threads {
                handle
                    .join()
                    .map_err(|_| io::Error::other("worker panicked"))??;
            }
            Ok(())
        })
    };
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    // Fail closed if creation failed or the scratch directory changed.
    result?;
    if names(dir)? != source {
        return Err(io::Error::other("created filenames differ from the input"));
    }
    for name in source {
        fs::remove_file(dir.join(name))?;
    }
    fs::remove_dir(dir)?;
    Ok(ms)
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 2 {
        return Err(io::Error::other("usage: create <prebuilt-box>"));
    }
    let input = Path::new(&args[1]).components().as_path();
    let source = names(input)?;
    if source.is_empty() {
        return Err(io::Error::other("empty input directory"));
    }
    let input = fs::canonicalize(input)?;
    let parent = input
        .parent()
        .ok_or_else(|| io::Error::other("expected a parent directory"))?;
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let mut series = [Vec::new(), Vec::new(), Vec::new()];
    let orders = [
        [1, 2, 4],
        [4, 1, 2],
        [2, 4, 1],
        [1, 4, 2],
        [2, 1, 4],
        [4, 2, 1],
    ];
    for (round, order) in orders.iter().enumerate() {
        for &workers in order {
            let dir = parent.join(format!(
                "p{:x}{:08x}{}{}",
                std::process::id(),
                token as u32,
                round,
                workers
            ));
            let ms = trial(&dir, &source, workers)
                .map_err(|e| io::Error::other(format!("{:?}: {e}", dir)))?;
            series[workers.trailing_zeros() as usize].push(ms);
            println!(
                "create round={} workers={} files={} wall_ms={:.6}",
                round + 1,
                workers,
                source.len(),
                ms
            );
        }
    }
    for (i, samples) in series.iter_mut().enumerate() {
        samples.sort_by(f64::total_cmp);
        println!(
            "median workers={} files={} rounds={} wall_ms={:.6}",
            1 << i,
            source.len(),
            samples.len(),
            (samples[2] + samples[3]) / 2.0
        );
    }
    Ok(())
}
