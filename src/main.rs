use sigmaos_fstrim::{FstrimManager, TrimSupport, TrimTarget};
use std::path::PathBuf;
use std::process;

fn state_path() -> PathBuf {
    dirs::state_dir()
        .map(|p| p.join("sigmaos/fstrim.json"))
        .unwrap_or_else(|| PathBuf::from("/var/lib/sigmaos/fstrim.json"))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: {} <command> [args]", args[0]);
        eprintln!("Commands:");
        eprintln!("  targets                 List trim targets");
        eprintln!("  due                     List targets due for trim");
        eprintln!("  add <mp> <dev> <fs>     Add trim target");
        eprintln!("  remove <mp>             Remove target");
        eprintln!("  support <mp> <status>   Set support (supported|disabled|unsupported|unknown)");
        eprintln!("  enable <mp> | disable <mp>  Toggle target");
        eprintln!("  interval <mp> <hours>   Set trim interval");
        eprintln!("  trim <mp> <bytes> <ms> <success>  Record trim");
        eprintln!("  periodic <on|off>       Toggle periodic trim");
        eprintln!("  stats                   Show statistics");
        eprintln!("  path                    Show state path");
        process::exit(1);
    }

    let mut mgr = FstrimManager::new(state_path())?;

    match args[1].as_str() {
        "targets" => {
            for t in mgr.list_targets() {
                println!(
                    "{} dev={} fs={} support={:?} enabled={} interval={}h trimmed={} count={}",
                    t.mount_point,
                    t.device,
                    t.filesystem,
                    t.support,
                    t.enabled,
                    t.interval_hours,
                    t.total_trimmed_bytes,
                    t.trim_count
                );
            }
        }
        "due" => {
            for t in mgr.due_targets() {
                println!(
                    "{} (last trim: {:?})",
                    t.mount_point,
                    t.last_trim.map(|t| t.to_string())
                );
            }
        }
        "add" => {
            if args.len() < 5 {
                eprintln!("Usage: {} add <mp> <dev> <fs>", args[0]);
                process::exit(1);
            }
            let target = TrimTarget::new(args[2].clone(), args[3].clone(), args[4].clone())?;
            mgr.add_target(target)?;
            mgr.save()?;
            println!("Target added");
        }
        "remove" => {
            if args.len() < 3 {
                eprintln!("Usage: {} remove <mp>", args[0]);
                process::exit(1);
            }
            if mgr.remove_target(&args[2]) {
                mgr.save()?;
                println!("Target removed");
            } else {
                eprintln!("Target not found");
                process::exit(1);
            }
        }
        "support" => {
            if args.len() < 4 {
                eprintln!("Usage: {} support <mp> <status>", args[0]);
                process::exit(1);
            }
            if let Some(t) = mgr.targets.get_mut(&args[2]) {
                t.support = match args[3].as_str() {
                    "supported" => TrimSupport::Supported,
                    "disabled" => TrimSupport::Disabled,
                    "unsupported" => TrimSupport::Unsupported,
                    _ => TrimSupport::Unknown,
                };
                mgr.save()?;
                println!("Support updated");
            } else {
                eprintln!("Target not found");
                process::exit(1);
            }
        }
        "enable" | "disable" => {
            if args.len() < 3 {
                eprintln!("Usage: {} {} <mp>", args[0], args[1]);
                process::exit(1);
            }
            if let Some(t) = mgr.targets.get_mut(&args[2]) {
                t.enabled = args[1] == "enable";
                mgr.save()?;
                println!(
                    "{}",
                    if args[1] == "enable" {
                        "Enabled"
                    } else {
                        "Disabled"
                    }
                );
            } else {
                eprintln!("Target not found");
                process::exit(1);
            }
        }
        "interval" => {
            if args.len() < 4 {
                eprintln!("Usage: {} interval <mp> <hours>", args[0]);
                process::exit(1);
            }
            if let Some(t) = mgr.targets.get_mut(&args[2]) {
                t.interval_hours = args[3].parse()?;
                mgr.save()?;
                println!("Interval set");
            } else {
                eprintln!("Target not found");
                process::exit(1);
            }
        }
        "trim" => {
            if args.len() < 6 {
                eprintln!("Usage: {} trim <mp> <bytes> <ms> <success>", args[0]);
                process::exit(1);
            }
            let bytes: u64 = args[3].parse()?;
            let ms: u64 = args[4].parse()?;
            let success = args[5] == "true" || args[5] == "1";
            mgr.record_trim(&args[2], bytes, ms, success);
            mgr.save()?;
            println!("Trim recorded");
        }
        "periodic" => {
            if args.len() < 3 {
                eprintln!("Usage: {} periodic <on|off>", args[0]);
                process::exit(1);
            }
            mgr.periodic_enabled = args[2] == "on";
            mgr.save()?;
            println!(
                "Periodic trim {}",
                if args[2] == "on" {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        "stats" => {
            println!("Fstrim Statistics:");
            println!("  Targets: {}", mgr.targets.len());
            println!("  Due for trim: {}", mgr.due_targets().len());
            println!("  Total trimmed: {} bytes", mgr.total_trimmed_bytes());
            println!("  Total operations: {}", mgr.total_trim_count());
            println!("  Periodic enabled: {}", mgr.periodic_enabled);
        }
        "path" => println!("{}", state_path().display()),
        _ => {
            eprintln!("Unknown command: {}", args[1]);
            process::exit(1);
        }
    }
    Ok(())
}
