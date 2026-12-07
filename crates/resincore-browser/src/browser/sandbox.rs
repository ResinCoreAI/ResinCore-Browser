//! What the browser shows when a child process could not be sandboxed (phase-3 design §14,
//! ARCHITECTURE §5: fail closed). The runtime reports such a child as gone (`RendererGone`, or
//! failed requests); the window driver calls these first, so the tabs show an error page that
//! says why instead of the crash page or a network error. No content of theirs runs.

use resincore_ipc::net::{FromNet, NetError};
use resincore_ipc::types::{RendererId, ReqId};

use super::{Browser, ErrorKind, NetPurpose, TabContent};
use crate::event::ShellEffect;

impl Browser {
    /// Renderer channel `id` may not run because its process could not be sandboxed: as
    /// `ShellEvent::RendererGone`, but its tab shows an error page with `reason`. Returns what
    /// the outside world must do. A channel the browser no longer knows changes nothing.
    pub fn renderer_refused(&mut self, id: RendererId, reason: &str) -> Vec<ShellEffect> {
        let Some(tab) = self.channels.get(&id).map(|c| c.tab) else {
            return std::mem::take(&mut self.out);
        };
        let url = self.tab_index(tab).and_then(|ti| {
            let t = self.tabs.get(ti)?;
            Some(
                t.loading
                    .as_ref()
                    .map_or_else(|| t.url.clone(), |p| p.url.clone()),
            )
        });
        self.renderer_gone(id);
        if let (Some(ti), Some(url)) = (self.tab_index(tab), url) {
            if let Some(t) = self.tabs.get_mut(ti) {
                // `Address`, not `Network`: retrying cannot help until the sandbox works.
                t.content = TabContent::Error {
                    url,
                    reason: reason.to_owned(),
                    kind: ErrorKind::Address,
                };
            }
            if ti == self.active {
                self.redraw_all();
            }
        }
        std::mem::take(&mut self.out)
    }

    /// The network process may not run because it could not be sandboxed: every request in
    /// flight fails, and a navigation waiting for one shows an error page with `reason`.
    /// Returns what the outside world must do.
    pub fn net_refused(&mut self, reason: &str) -> Vec<ShellEffect> {
        let reqs: Vec<ReqId> = self.net.keys().copied().collect();
        for req in reqs {
            let navigation = match self.net.get(&req).map(|r| &r.purpose) {
                Some(NetPurpose::Document { tab }) => self.tab_index(*tab).filter(|ti| {
                    self.tabs[*ti]
                        .loading
                        .as_ref()
                        .is_some_and(|p| p.net_req == req)
                }),
                _ => None,
            };
            match navigation {
                Some(ti) => {
                    self.drop_net_request(req, false);
                    self.fail_navigation(ti, reason);
                }
                None => self.net_message(FromNet::Failed {
                    req,
                    error: NetError::Blocked,
                }),
            }
        }
        std::mem::take(&mut self.out)
    }
}
