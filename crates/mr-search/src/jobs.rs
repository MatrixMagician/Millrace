//! The searches of the Web API. Ported from upstream's `src/webui/searchjobmanager.cpp`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mr_config::{SettingsStore, Utf8Path};
use mr_core::{Log, LogKind};
use tokio::select;
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;
use tokio::time::sleep;

use crate::plugins::{Query, SearchPlugins, lock};
use crate::result::SearchResult;
use crate::store::Store;

const MAX_RUNNING: usize = 5;
const TIME_LIMIT: Duration = Duration::from_secs(3 * 60);

/// A search as it is now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchJob {
    pub id: i32,
    pub pattern: String,
    pub category: String,
    pub plugins: Vec<String>,
    pub is_running: bool,
    pub results: Arc<Vec<SearchResult>>,
}

struct Entry {
    job: SearchJob,
    /// Dropping it stops the search.
    stop: Option<oneshot::Sender<()>>,
}

/// What the settings say about searches.
#[derive(Clone, Copy, PartialEq)]
struct Kept {
    jobs: bool,
    results: bool,
}

/// Runs searches and remembers them. Cheap to clone.
#[derive(Clone)]
pub struct SearchJobs(Arc<Inner>);

struct Inner {
    plugins: Arc<SearchPlugins>,
    settings: Arc<SettingsStore>,
    log: Arc<Log>,
    store: Store,
    /// In the order in which they began.
    entries: Mutex<Vec<Entry>>,
    /// Held while the list and the disk change together.
    kept: tokio::sync::Mutex<Kept>,
}

impl Inner {
    fn read_settings(settings: &SettingsStore) -> Kept {
        Kept {
            jobs: settings.get("Search/StoreSearchJobs", false),
            results: settings.get("Search/StoreSearchJobResults", false),
        }
    }

    async fn on_disk(&self, work: impl FnOnce(&Store) -> Result<(), String> + Send + 'static) {
        let store = self.store.clone();
        let done = spawn_blocking(move || work(&store)).await;
        if let Err(reason) = done.unwrap_or_else(|error| Err(error.to_string())) {
            self.log.add(LogKind::Warning, reason);
        }
    }

    fn jobs(&self) -> Vec<SearchJob> {
        lock(&self.entries).iter().map(|entry| entry.job.clone()).collect()
    }

    async fn save(&self, kept: Kept) {
        let jobs = self.jobs();
        self.on_disk(move |store| {
            if kept.jobs {
                return store.save(&jobs);
            }
            store.remove_all();
            Ok(())
        })
        .await;
    }

    /// Changes a search, unless it is gone.
    fn change(&self, id: i32, change: impl FnOnce(&mut Entry)) -> bool {
        lock(&self.entries).iter_mut().find(|entry| entry.job.id == id).map(change).is_some()
    }

    async fn finish(&self, id: i32) {
        let kept = self.kept.lock().await;
        // Clients may end the program as soon as the search has ended, so its results are saved before.
        if kept.jobs
            && kept.results
            && let Some(job) = self.jobs().into_iter().find(|job| job.id == id)
        {
            self.on_disk(move |store| store.save_results(&job)).await;
        }
        self.change(id, |entry| entry.job.is_running = false);
    }
}

impl SearchJobs {
    /// Reads the searches of the last time. `data` is the data folder of the profile.
    pub fn load(plugins: Arc<SearchPlugins>, settings: Arc<SettingsStore>, log: Arc<Log>, data: &Utf8Path) -> Self {
        let store = Store::new(data);
        let kept = Inner::read_settings(&settings);
        let jobs = if kept.jobs { store.load(kept.results) } else { Ok(Vec::new()) };
        let jobs = jobs.unwrap_or_else(|reason| {
            log.add(LogKind::Warning, reason);
            Vec::new()
        });
        let entries = Mutex::new(jobs.into_iter().map(|job| Entry { job, stop: None }).collect());
        Self(Arc::new(Inner { plugins, settings, log, store, entries, kept: tokio::sync::Mutex::new(kept) }))
    }

    pub fn plugins(&self) -> &Arc<SearchPlugins> {
        &self.0.plugins
    }

    /// Returns the ID of the search, or a text for the user.
    pub async fn start(&self, pattern: &str, category: &str, plugins: Vec<String>) -> Result<i32, String> {
        let kept = self.0.kept.lock().await;
        let (stop, stopped) = oneshot::channel();
        let query = Query { pattern: pattern.to_owned(), category: category.to_owned(), plugins };
        let id = {
            let mut entries = lock(&self.0.entries);
            if entries.iter().filter(|entry| entry.job.is_running).count() >= MAX_RUNNING {
                return Err(format!("Unable to create more than {MAX_RUNNING} concurrent searches."));
            }
            let mut id = rand::random_range(1..=i32::MAX);
            while entries.iter().any(|entry| entry.job.id == id) {
                id = rand::random_range(1..=i32::MAX);
            }
            let Query { pattern, category, plugins } = query.clone();
            let job = SearchJob { id, pattern, category, plugins, is_running: true, results: Arc::default() };
            entries.push(Entry { job, stop: Some(stop) });
            id
        };
        self.0.save(*kept).await;
        let (inner, after) = (Arc::clone(&self.0), Arc::clone(&self.0));
        let search = async move {
            let stop = async {
                select! {
                    _ = stopped => {}
                    () = sleep(TIME_LIMIT) => {}
                }
            };
            let add = |results| {
                inner.change(id, |entry| Arc::make_mut(&mut entry.job.results).extend(results));
            };
            inner.plugins.search(&query, stop, add).await;
        };
        self.0.plugins.spawn(search, async move { after.finish(id).await });
        Ok(id)
    }

    /// False if there is no such search.
    pub fn stop(&self, id: i32) -> bool {
        self.0.change(id, |entry| drop(entry.stop.take()))
    }

    /// Stops the search if it runs. False if there is no such search.
    pub async fn delete(&self, id: i32) -> bool {
        let kept = self.0.kept.lock().await;
        let entry = {
            let mut entries = lock(&self.0.entries);
            entries.iter().position(|entry| entry.job.id == id).map(|index| entries.remove(index))
        };
        if entry.is_none() {
            return false;
        }
        self.0
            .on_disk(move |store| {
                store.remove_results(id);
                Ok(())
            })
            .await;
        self.0.save(*kept).await;
        true
    }

    pub fn get(&self, id: i32) -> Option<SearchJob> {
        lock(&self.0.entries).iter().find(|entry| entry.job.id == id).map(|entry| entry.job.clone())
    }

    /// The oldest first.
    pub fn all(&self) -> Vec<SearchJob> {
        self.0.jobs()
    }

    /// Follows the settings. Call it after every change.
    pub async fn configure(&self) {
        let mut kept = self.0.kept.lock().await;
        let (before, now) = (*kept, Inner::read_settings(&self.0.settings));
        *kept = now;
        if now.jobs != before.jobs {
            self.0.save(now).await;
        }
        if now.results == before.results {
            return;
        }
        let jobs = self.0.jobs();
        self.0
            .on_disk(move |store| {
                if now.jobs && now.results {
                    return jobs.iter().filter(|job| !job.is_running).try_for_each(|job| store.save_results(job));
                }
                store.remove_all_results();
                Ok(())
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::{advance, pause, resume, sleep, timeout};

    use super::SearchJobs;
    use crate::testing::{Rig, fixture};

    async fn wait_for(jobs: &SearchJobs, id: i32, results: usize, is_running: bool) {
        let reached = async {
            while jobs.get(id).is_none_or(|job| job.is_running != is_running || job.results.len() != results) {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(20), reached).await.unwrap();
    }

    #[tokio::test]
    async fn files_follow_the_settings() {
        let rig = Rig::new();
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        let set = async |jobs: &SearchJobs, keep_jobs: bool, keep_results: bool| {
            rig.settings.set("Search/StoreSearchJobs", &keep_jobs);
            rig.settings.set("Search/StoreSearchJobResults", &keep_results);
            jobs.configure().await;
        };
        let jobs = rig.jobs();
        let id = jobs.start("a", "all", vec!["fixture".to_owned()]).await.unwrap();
        wait_for(&jobs, id, 5, false).await;
        assert!(rig.stored().is_empty());
        set(&jobs, true, false).await;
        assert_eq!(rig.stored(), ["Session.json"]);
        set(&jobs, true, true).await;
        assert_eq!(rig.stored(), [format!("{id:04}.json"), "Session.json".to_owned()]);
        assert_eq!(rig.jobs().all(), jobs.all());
        set(&jobs, true, false).await;
        assert_eq!(rig.stored(), ["Session.json"]);
        assert!(rig.jobs().get(id).unwrap().results.is_empty());
        set(&jobs, false, false).await;
        assert!(rig.stored().is_empty() && rig.jobs().all().is_empty());
    }

    #[tokio::test]
    async fn a_search_ends_after_three_minutes() {
        let rig = Rig::new();
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        let jobs = rig.jobs();
        let id = jobs.start("slow", "all", vec!["fixture".to_owned()]).await.unwrap();
        wait_for(&jobs, id, 1, true).await;
        // The plugin itself waits for a minute of real time.
        pause();
        advance(Duration::from_secs(170)).await;
        resume();
        sleep(Duration::from_millis(300)).await;
        assert!(jobs.get(id).unwrap().is_running);
        pause();
        advance(Duration::from_secs(10)).await;
        resume();
        wait_for(&jobs, id, 1, false).await;
    }

    #[tokio::test]
    async fn the_end_of_the_program_ends_searches() {
        let rig = Rig::new();
        rig.settings.set("Search/StoreSearchJobs", &true);
        rig.settings.set("Search/StoreSearchJobResults", &true);
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        let jobs = rig.jobs();
        let id = jobs.start("slow", "all", vec!["fixture".to_owned()]).await.unwrap();
        wait_for(&jobs, id, 1, true).await;
        timeout(Duration::from_secs(5), rig.plugins.stop()).await.unwrap();
        // The search is remembered, but not what it had found. This is what upstream does.
        assert_eq!(rig.stored(), ["Session.json"]);
        assert_eq!(rig.jobs().get(id).map(|job| job.results.len()), Some(0));
    }
}
