//! Macros for attributes that reflect content attributes (HTML §2.6.1).

/// A `DOMString` attribute reflecting content attribute `$attr`.
macro_rules! reflect_str {
    ($get:ident, $set:ident, $attr:literal) => {
        pub(crate) fn $get(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
        ) -> Result<String, resincore_script::vm::Exception> {
            crate::impls::element::reflect(rt, this, $attr)
        }

        pub(crate) fn $set(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
            v: String,
        ) -> Result<(), resincore_script::vm::Exception> {
            crate::impls::element::set_reflect(rt, this, $attr, &v)
        }
    };
}

/// A `boolean` attribute reflecting content attribute `$attr`.
macro_rules! reflect_bool {
    ($get:ident, $set:ident, $attr:literal) => {
        pub(crate) fn $get(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
        ) -> Result<bool, resincore_script::vm::Exception> {
            crate::impls::element::reflect_bool(rt, this, $attr)
        }

        pub(crate) fn $set(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
            v: bool,
        ) -> Result<(), resincore_script::vm::Exception> {
            crate::impls::element::set_reflect_bool(rt, this, $attr, v)
        }
    };
}

/// A `USVString` attribute reflecting URL content attribute `$attr`.
macro_rules! reflect_url {
    ($get:ident, $set:ident, $attr:literal) => {
        pub(crate) fn $get(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
        ) -> Result<String, resincore_script::vm::Exception> {
            crate::impls::element::reflect_url(rt, this, $attr)
        }

        pub(crate) fn $set(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
            v: String,
        ) -> Result<(), resincore_script::vm::Exception> {
            crate::impls::element::set_reflect(rt, this, $attr, &v)
        }
    };
}

/// A nullable `DOMString` attribute reflecting `$attr` (`null` removes it).
macro_rules! reflect_opt {
    ($get:ident, $set:ident, $attr:literal) => {
        pub(crate) fn $get(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
        ) -> Result<Option<String>, resincore_script::vm::Exception> {
            crate::impls::element::reflect_opt(rt, this, $attr)
        }

        pub(crate) fn $set(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
            v: Option<String>,
        ) -> Result<(), resincore_script::vm::Exception> {
            crate::impls::element::set_reflect_opt(rt, this, $attr, v)
        }
    };
}

/// `form`: the element's form owner.
macro_rules! form_owner {
    () => {
        pub(crate) fn form(
            rt: &mut resincore_script::vm::Runtime,
            this: resincore_dom::NodeId,
        ) -> Result<Option<resincore_dom::NodeId>, resincore_script::vm::Exception> {
            crate::impls::forms::form_owner(rt, this)
        }
    };
}
