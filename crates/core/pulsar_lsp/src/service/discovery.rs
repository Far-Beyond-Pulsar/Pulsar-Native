//! Discover installable language servers during the editor's class scan.

use std::collections::HashSet;

use pulsar_language::LocateContext;

use super::*;

/// A snapshot for the class scanner. The worker resolves roots from actual
/// markers and checks executables without starting or installing anything.
pub struct ClassServerScan {
    project: PathBuf,
    known: HashSet<ServerId>,
    seen: HashSet<ServerId>,
    specs: HashMap<&'static str, (&'static LanguageServerSpec, ServerSettings)>,
    found: Vec<Discovery>,
}

struct Discovery {
    language: &'static Language,
    spec: &'static LanguageServerSpec,
    id: ServerId,
    path: Option<PathBuf>,
    available: bool,
}

impl ClassServerScan {
    /// Record a class of one enabled language. Only called on the worker.
    pub fn observe(&mut self, language: &'static Language, dir: &Path) {
        let Some(&(spec, ref settings)) = self.specs.get(language.id) else {
            return;
        };
        let Some(file) = language
            .class_markers
            .iter()
            .map(|name| dir.join(name))
            .find(|path| engine_fs::virtual_fs::is_file(path))
        else {
            return;
        };
        let Some(root) = spec.roots.root_for(&file, &self.project) else {
            return;
        };
        let id = ServerId {
            server: spec.id,
            root,
        };
        if !self.seen.insert(id.clone()) || self.known.contains(&id) {
            return;
        }
        let context = LocateContext::new(&self.project, settings.path.clone(), &|_| {});
        self.found.push(Discovery {
            language,
            spec,
            id,
            path: settings.path.clone(),
            available: (spec.find)(&context).is_some(),
        });
    }
}

impl LanguageServers {
    /// Skip probes for servers already listed, including on later rescans.
    pub fn class_server_scan(&self, cx: &gpui::App) -> Option<ClassServerScan> {
        Some(ClassServerScan {
            project: self.project_root.clone()?,
            known: self
                .servers
                .iter()
                .map(|s| s.read(cx).id().clone())
                .collect(),
            seen: HashSet::new(),
            specs: active_servers()
                .into_iter()
                .filter(|(lang, _)| !lang.class_markers.is_empty())
                .map(|(lang, base)| (lang.id, configured(lang, base)))
                .filter(|(_, (spec, settings))| {
                    settings.enabled && (spec.installer.is_some() || spec.releases.is_some())
                })
                .collect(),
            found: Vec::new(),
        })
    }

    /// Advertise the discoveries without touching servers that started or
    /// changed while the scan ran.
    pub fn apply_class_scan(&mut self, scan: ClassServerScan, cx: &mut Context<Self>) {
        if self.project_root() != Some(scan.project.as_path()) {
            return;
        }
        // Losing the last class in a root withdraws its offer. Once someone
        // has used the server its ordinary lifecycle takes over.
        for id in scan.known.difference(&scan.seen) {
            if let Some(server) = self.server(id, cx) {
                if server.read(cx).awaiting_first_start() {
                    self.remove(&server, StopReason::Requested, cx);
                }
            }
        }
        for hit in scan.found {
            let Some(base) = hit.language.server else {
                continue;
            };
            if !pulsar_plugins::origin_enabled(hit.language.origin)
                || self.server(&hit.id, cx).is_some()
            {
                continue;
            }
            let (spec, settings) = configured(hit.language, base);
            if !settings.enabled || !std::ptr::eq(spec, hit.spec) || settings.path != hit.path {
                continue;
            }
            let server = self.ensure_server(hit.language, spec, hit.id.root, settings, cx);
            if !hit.available {
                server.update(cx, |server, _| server.mark_unavailable());
            }
        }
    }
}
