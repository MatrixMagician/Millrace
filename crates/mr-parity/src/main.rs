//! Replays one scenario inside the container of upstream and prints the transcript. `cargo xtask record-api` runs it.
//! usage: mr-parity <scenario file> <fixture directory>

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_parity::{Place, Scenario, Seeder, Site, World, replay};

struct Container {
    site: Site,
    seeder: Option<Child>,
}

impl Drop for Container {
    fn drop(&mut self) {
        if let Some(seeder) = &mut self.seeder {
            // It ends when its input closes.
            drop(seeder.stdin.take());
            let _ = seeder.wait();
        }
    }
}

impl Place for Container {
    /// The script that runs upstream leaves a marker when it has ended, and starts it again when the marker is gone.
    fn restart(&mut self) -> Result<()> {
        let marker = self.site.profile.join("stopped");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !marker.exists() {
            ensure!(Instant::now() < deadline, "the program does not end");
            sleep(Duration::from_millis(50));
        }
        Ok(fs::remove_file(marker)?)
    }

    fn start_seeder(&mut self, seeder: &Seeder) -> Result<()> {
        let program = std::env::current_exe()?.with_file_name("mr-seeder");
        let torrent = self.site.fixtures.join("torrents").join(&seeder.torrent).with_extension("torrent");
        let mut child = Command::new(program)
            .args([torrent, self.site.profile.join("content")])
            .args([self.site.ports.seeder.to_string(), seeder.rate.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut magnet = String::new();
        BufReader::new(child.stdout.take().context("the output is piped")?).read_line(&mut magnet)?;
        self.seeder = Some(child);
        ensure!(magnet.starts_with("magnet:"), "the seeder did not start");
        Ok(())
    }
}

fn main() -> Result<()> {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let scenario = Scenario::load(&arguments.next().context("missing scenario file")?)?;
    let site = Site::upstream(arguments.next().context("missing fixture directory")?);
    World::bind(site.ports.world, &site.fixtures)?.serve();
    let mut container = Container { site: site.clone(), seeder: None };
    let transcript = replay(&scenario, &site, &mut container).to_json();
    println!("{}", serde_json::to_string_pretty(&transcript)?);
    Ok(())
}
