//! The capabilities the warden keeps and the bounding set it leaves, read from the process
//! rather than assumed.

use rustix::thread::{
    CapabilitySet, CapabilitySets, capabilities, capability_is_in_bounding_set,
    clear_ambient_capability_set, remove_capability_from_bounding_set, set_capabilities,
};

/// What the warden uses: chown for the places it makes, setuid and setgid to start children as
/// their users, kill to end other users' processes, fsetid to keep modes it sets.
pub const KEEP: CapabilitySet = CapabilitySet::CHOWN
    .union(CapabilitySet::SETUID)
    .union(CapabilitySet::SETGID)
    .union(CapabilitySet::KILL)
    .union(CapabilitySet::FSETID);

/// What the builder, which runs as root under the warden and gets the bounding set at its exec,
/// uses besides: `CAP_DAC_OVERRIDE`. Measured: its suites pass with this alone and fail
/// without it.
pub const BUILDER: CapabilitySet = CapabilitySet::DAC_OVERRIDE;

/// The bounding set the warden leaves.
pub const BOUND: CapabilitySet = KEEP.union(BUILDER);

const NAMES: [(CapabilitySet, &str); 5] = [
    (CapabilitySet::CHOWN, "chown"),
    (CapabilitySet::SETUID, "setuid"),
    (CapabilitySet::SETGID, "setgid"),
    (CapabilitySet::KILL, "kill"),
    (CapabilitySet::FSETID, "fsetid"),
];

/// The bounding set as the kernel reports it, for the capabilities this crate can name.
fn bounding() -> CapabilitySet {
    CapabilitySet::all()
        .iter()
        .filter(|&cap| capability_is_in_bounding_set(cap).unwrap_or(false))
        .fold(CapabilitySet::empty(), |set, cap| set | cap)
}

/// Checks that each kept capability is effective and bounded, then cuts the bounding set to
/// [`BOUND`], clears the ambient and inheritable sets, and keeps [`KEEP`] alone in its own
/// effective and permitted sets. It runs before any thread is made, since each of these is a
/// thread's and a new thread copies its maker's. Only root needs them: a warden of another
/// user starts only that user.
pub(crate) fn check_and_drop() -> Result<(), String> {
    if !rustix::process::geteuid().is_root() {
        return Ok(());
    }
    let sets = capabilities(None).map_err(|e| format!("cannot read the capabilities: {e}"))?;
    let bounded = bounding();
    let missing: Vec<&str> = NAMES
        .iter()
        .filter(|(cap, _)| !sets.effective.contains(*cap) || !bounded.contains(*cap))
        .map(|(_, name)| *name)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "the warden runs as root without {}",
            missing.join(", ")
        ));
    }
    // Dropping from the bounding set takes setpcap, which goes last with the rest.
    for cap in bounded.difference(BOUND).iter() {
        remove_capability_from_bounding_set(cap)
            .map_err(|e| format!("cannot drop {cap:?} from the bounding set: {e}"))?;
    }
    clear_ambient_capability_set().map_err(|e| format!("cannot clear the ambient set: {e}"))?;
    set_capabilities(
        None,
        CapabilitySets {
            effective: KEEP,
            permitted: KEEP,
            inheritable: CapabilitySet::empty(),
        },
    )
    .map_err(|e| format!("cannot keep only {KEEP:?}: {e}"))?;
    let now = capabilities(None).map_err(|e| format!("cannot read the capabilities: {e}"))?;
    let left = bounding();
    if now.effective != KEEP || now.permitted != KEEP || !left.difference(BOUND).is_empty() {
        return Err(format!(
            "the capabilities did not drop: effective {:?}, bounding {left:?}",
            now.effective
        ));
    }
    Ok(())
}
