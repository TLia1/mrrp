//! The fonts that a theme can use: the system's, and one of Mrrp's own.

use std::fmt;
use std::sync::Arc;

use slint::PlatformError;
use slint::fontique_012::fontique::{
    Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, ScriptExt,
};
use slint::fontique_012::set_shared_collection;

/// Inter, for Latin, Greek and Cyrillic. Without any font Slint panics at
/// the first text, and not every system has one.
const BUILT_IN: &[u8] = include_bytes!("../fonts/Inter.ttf");

/// Every font there is.
pub struct Fonts(Collection);

impl Fonts {
    /// Finds the system's fonts and adds the built-in one, which is used
    /// last. This takes a while, and another thread can do it.
    pub fn find() -> Self {
        Self::collect(true)
    }

    /// Only the built-in one: with that, a theme looks the same everywhere.
    pub fn built_in() -> Self {
        Self::collect(false)
    }

    fn collect(system_fonts: bool) -> Self {
        let mut fonts = Collection::new(CollectionOptions { shared: true, system_fonts });
        let own = fonts.register_fonts(Blob::new(Arc::new(BUILT_IN)), None);
        let own: Vec<_> = own.iter().map(|(family, _)| *family).collect();
        for family in [GenericFamily::SansSerif, GenericFamily::SystemUi, GenericFamily::UiSansSerif] {
            fonts.append_generic_families(family, own.iter().copied());
        }
        for (script, _) in Script::all_samples() {
            fonts.append_fallbacks(FallbackKey::new(*script, None), own.iter().copied());
        }
        Self(fonts)
    }

    /// Gives them to Slint. To be called once, before a platform is set.
    pub fn install(self) -> Result<(), PlatformError> {
        set_shared_collection(self.0)
    }
}

impl fmt::Debug for Fonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fonts")
    }
}
