//! The specific HTML element interfaces without form state (HTML §4): script, links, media,
//! metadata. Most members reflect content attributes.

pub(crate) mod script {
    use resincore_dom::NodeId;
    use resincore_script::vm::{Exception, Runtime};

    use super::super::{node, tree, with_node};

    reflect_url!(src, set_src, "src");
    reflect_str!(type_, set_type, "type");
    reflect_bool!(no_module, set_no_module, "nomodule");
    reflect_bool!(defer, set_defer, "defer");
    reflect_opt!(cross_origin, set_cross_origin, "crossorigin");
    reflect_str!(integrity, set_integrity, "integrity");
    reflect_str!(charset, set_charset, "charset");
    reflect_str!(referrer_policy, set_referrer_policy, "referrerpolicy");

    /// `async`: script-created scripts are async unless set to false ("force async").
    pub(crate) fn async_(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
        crate::impls::element::reflect_bool(rt, this, "async")
    }

    pub(crate) fn set_async(rt: &mut Runtime, this: NodeId, v: bool) -> Result<(), Exception> {
        crate::impls::element::set_reflect_bool(rt, this, "async", v)
    }

    pub(crate) fn text(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        with_node(rt, this, tree::child_text)
    }

    pub(crate) fn set_text(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        node::set_text_content(rt, this, Some(v))
    }
}

pub(crate) mod anchor {
    use resincore_dom::NodeId;
    use resincore_script::vm::{Exception, Runtime};

    reflect_str!(target, set_target, "target");
    reflect_str!(download, set_download, "download");
    reflect_str!(rel, set_rel, "rel");
    reflect_url!(href, set_href, "href");

    pub(crate) fn text(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        Ok(crate::impls::node::text_content(rt, this)?.unwrap_or_default())
    }

    pub(crate) fn set_text(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        crate::impls::node::set_text_content(rt, this, Some(v))
    }
}

pub(crate) mod link {
    reflect_url!(href, set_href, "href");
    reflect_opt!(cross_origin, set_cross_origin, "crossorigin");
    reflect_str!(rel, set_rel, "rel");
    reflect_str!(as_, set_as, "as");
    reflect_str!(media, set_media, "media");
    reflect_str!(type_, set_type, "type");
}

pub(crate) mod image {
    reflect_str!(alt, set_alt, "alt");
    reflect_url!(src, set_src, "src");
    reflect_str!(srcset, set_srcset, "srcset");
    reflect_str!(sizes, set_sizes, "sizes");
    reflect_opt!(cross_origin, set_cross_origin, "crossorigin");
    reflect_str!(loading, set_loading, "loading");
    reflect_str!(decoding, set_decoding, "decoding");
}

pub(crate) mod iframe {
    use resincore_dom::NodeId;
    use resincore_script::vm::{Exception, Runtime, Value};

    reflect_url!(src, set_src, "src");
    reflect_str!(name, set_name, "name");

    /// Nested browsing contexts are not supported: always `null`.
    pub(crate) fn content_window(_rt: &mut Runtime, _this: NodeId) -> Result<Value, Exception> {
        Ok(Value::NULL)
    }
}

pub(crate) mod template {
    use resincore_dom::{NodeId, NodeRef};
    use resincore_script::vm::{Exception, Runtime};

    use super::super::{mutate, with_node};

    pub(crate) fn content(rt: &mut Runtime, this: NodeId) -> Result<NodeId, Exception> {
        if let Some(c) = with_node(rt, this, |n| n.template_contents().map(NodeRef::id))? {
            return Ok(c);
        }
        mutate(rt, |d| {
            let f = d.create_fragment()?;
            d.set_template_contents(this, f)?;
            Ok(f)
        })
    }
}

pub(crate) mod style {
    reflect_str!(media, set_media, "media");
}

pub(crate) mod meta {
    reflect_str!(name, set_name, "name");
    reflect_str!(http_equiv, set_http_equiv, "http-equiv");
    reflect_str!(content, set_content, "content");
}

pub(crate) mod label {
    reflect_str!(html_for, set_html_for, "for");
}
