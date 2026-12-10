//! Browser proof host requests with the same source scope as the desktop pane.

use pancake::config::DevicePreference;
use pancake::job::region::ProofRegion;
use pancake::registration::Bounds;
use serde_json::json;
use slint_interpreter::{ComponentInstance, Value};

use crate::presentation::{self as view, Geometry, UiResult};
use crate::proof::{self, Action};

use super::{Session, projects, send};

/// Convert a shared proof command into a browser worker request.
/// # Errors
/// Returns an invalid workspace binding or failed host dispatch.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    if let Err(error) = execute(session, window, proof::action(args)) {
        window.set_property("proof-busy", false.into())?;
        view::text(window, "proof-status", &error.to_string())?;
    }
    Ok(())
}

/// Freeze the current settings or resolve both exact retained render IDs.
/// # Errors
/// Returns invalid source settings, incompatible bounds or a failed host dispatch.
fn execute(session: &Session, window: &ComponentInstance, action: UiResult<Action>) -> UiResult {
    match action? {
        Action::Close => {
            let id = proof::close(window)?;
            send(&session.host, &json!({ "type": "proof-cancel", "id": id }))
        }
        Action::Render(region) => {
            let settings = projects::settings(session, window, DevicePreference::Gpu)?;
            let files: Vec<_> = session
                .sources
                .iter()
                .filter(|file| !file.excluded)
                .map(|file| file.id)
                .collect();
            if files.len() < 2 {
                return Err("Choose at least two included frames for the proof.".into());
            }
            let id = proof::begin(window, "Preparing regional proof…")?;
            send(
                &session.host,
                &json!({ "type": "proof-render", "id": id, "files": files,
                "settings": settings, "region": coordinates(region) }),
            )
        }
        Action::Compare {
            rows: [a, b],
            region,
        } => {
            let [a, b] = [usize::try_from(a)?, usize::try_from(b)?];
            let (a, first_a, geometry_a) = session
                .jobs
                .proof_target(a)
                .ok_or("Saved render A is unavailable.")?;
            let (b, first_b, geometry_b) = session
                .jobs
                .proof_target(b)
                .ok_or("Saved render B is unavailable.")?;
            if first_a != first_b
                || geometry_a.base_width != geometry_b.base_width
                || geometry_a.base_height != geometry_b.base_height
            {
                return Err("Choose renders based on the same first capture and canvas.".into());
            }
            let a_crop = crop(geometry_a)?;
            let b_crop = crop(geometry_b)?;
            let region = region.map_or_else(|| ProofRegion::centered(a_crop, b_crop), Ok)?;
            region.check_within(a_crop)?;
            region.check_within(b_crop)?;
            let id = proof::begin(window, "Reading exact render pixels…")?;
            send(
                &session.host,
                &json!({ "type": "proof-compare", "id": id,
                "results": [a, b], "region": coordinates(region) }),
            )
        }
    }
}

/// Preserve the selected result's exact crop in the original canvas.
/// # Errors
/// Returns an unavailable coordinate or invalid render extent.
fn crop(geometry: Geometry) -> UiResult<Bounds> {
    Ok(Bounds::new(
        usize::try_from(geometry.x)?,
        usize::try_from(geometry.y)?,
        usize::try_from(geometry.width)?,
        usize::try_from(geometry.height)?,
    )?)
}

/// Serialize four absolute canvas bounds in the worker's documented order.
fn coordinates(region: ProofRegion) -> [usize; 4] {
    let region = region.bounds();
    [region.x(), region.y(), region.width(), region.height()]
}
