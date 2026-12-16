//! Reproducible release-mode benchmark harness for `cairn` Valkey / Redis
//! cursor-based `SCAN` key pagination and prefix-tree construction.

use std::env;
use std::fs;
use std::time::Instant;

use cairn_core::{EngineId, EnvironmentTag, ExecutionContext, KeyValueDriver};
use cairn_drivers_nosql::{
    build_prefix_tree, RedisConnectOptions, RedisDriver, RedisTopologyConfig,
};
use uuid::Uuid;

fn read_proc_status_kb(key: &str) -> u64 {
    let Ok(content) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(val) = rest.split_whitespace().next() {
                if let Ok(kb) = val.parse::<u64>() {
                    return kb;
                }
            }
        }
    }
    0
}

fn rss_mib() -> f64 {
    read_proc_status_kb("VmRSS:") as f64 / 1024.0
}

fn hwm_mib() -> f64 {
    read_proc_status_kb("VmHWM:") as f64 / 1024.0
}

fn setup_valkey(url: &str, total_keys: usize) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let t0 = Instant::now();
        let client = redis::Client::open(url)?;
        let mut conn = client.get_multiplexed_async_connection().await?;
        let _: () = redis::cmd("FLUSHDB").query_async(&mut conn).await?;

        let batch_size = 1_000usize;
        let prefixes = [
            "session",
            "cache:user",
            "queue:job",
            "metrics:api",
            "feature",
        ];
        let mut idx = 0usize;
        while idx < total_keys {
            let mut pipe = redis::pipe();
            let end = (idx + batch_size).min(total_keys);
            for k in idx..end {
                let prefix = prefixes[k % prefixes.len()];
                pipe.cmd("SET")
                    .arg(format!("{prefix}:tenant-{:02}:item-{k:06}", k % 20))
                    .arg(format!("val-{k}"))
                    .ignore();
            }
            let _: () = pipe.query_async(&mut conn).await?;
            idx = end;
        }
        println!(
            "SETUP_VALKEY keys={total_keys} elapsed_ms={:.1}",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_valkey_scan(url: &str, pages: usize) -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let rss_start = rss_mib();
        let driver = RedisDriver::connect(RedisConnectOptions {
            engine: EngineId::Valkey,
            topology: RedisTopologyConfig::Standalone {
                url: url.to_string(),
            },
            read_only: true,
            connect_timeout_ms: Some(10_000),
        })
        .await?;
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, true);

        let mut cursor = 0u64;
        let mut total_scanned = 0usize;
        let mut page_times = Vec::with_capacity(pages);
        let t_total = Instant::now();
        for _ in 0..pages {
            let tp = Instant::now();
            let page = driver.scan_keys(&ctx, cursor, Some("*"), 200).await?;
            page_times.push(tp.elapsed().as_secs_f64() * 1000.0);
            total_scanned += page.keys.len();
            cursor = page.next_cursor;
            if cursor == 0 {
                break;
            }
        }
        let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
        page_times.sort_by(f64::total_cmp);
        let p50 = page_times
            .get(page_times.len() / 2)
            .copied()
            .unwrap_or(0.0);
        let p95 = page_times
            .get((page_times.len() * 95) / 100)
            .copied()
            .unwrap_or(0.0);
        let rss_end = rss_mib();
        let hwm_peak = hwm_mib();

        println!(
            "VALKEY_SCAN pages={} keys_scanned={total_scanned} total_ms={total_ms:.1} page_p50_ms={p50:.3} page_p95_ms={p95:.3} rss_start_mib={rss_start:.2} rss_end_mib={rss_end:.2} hwm_peak_mib={hwm_peak:.2}",
            page_times.len()
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn bench_prefix_tree(keys_count: usize) -> Result<(), Box<dyn std::error::Error>> {
    let prefixes = [
        "session",
        "cache:user",
        "queue:job",
        "metrics:api",
        "feature",
    ];
    let keys: Vec<String> = (0..keys_count)
        .map(|k| {
            format!(
                "{}:tenant-{:02}:item-{k:06}",
                prefixes[k % prefixes.len()],
                k % 20
            )
        })
        .collect();
    let t0 = Instant::now();
    let tree = build_prefix_tree(&keys, ":");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "PREFIX_TREE keys={keys_count} top_nodes={} elapsed_ms={elapsed_ms:.3}",
        tree.len()
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--setup-valkey") => {
            let url = args.get(2).ok_or("missing valkey url")?;
            let keys: usize = args
                .get(3)
                .map_or(100_000, |s| s.parse().unwrap_or(100_000));
            setup_valkey(url, keys)?;
        }
        Some("--bench-valkey-scan") => {
            let url = args.get(2).ok_or("missing valkey url")?;
            let pages: usize = args.get(3).map_or(50, |s| s.parse().unwrap_or(50));
            bench_valkey_scan(url, pages)?;
        }
        Some("--bench-prefix-tree") => {
            let keys: usize = args.get(2).map_or(10_000, |s| s.parse().unwrap_or(10_000));
            bench_prefix_tree(keys)?;
        }
        _ => {
            eprintln!("Usage: bench_kv_scan --setup-valkey <url> [keys] | --bench-valkey-scan <url> [pages] | --bench-prefix-tree [keys]");
        }
    }
    Ok(())
}
