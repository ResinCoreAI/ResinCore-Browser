//! Parse error codes (HTML Standard §13.2.2).

macro_rules! parse_errors {
    ($( $(#[$doc:meta])* $variant:ident => $code:literal, )*) => {
        /// A parse error defined by the HTML Standard (§13.2.2 "Parse errors").
        ///
        /// Parse errors never stop parsing; they are reported to
        /// [`TokenSink::parse_error`](crate::tokenizer::TokenSink::parse_error) and the
        /// tokenizer continues as the standard prescribes.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[non_exhaustive]
        pub enum ParseError {
            $( $(#[$doc])* $variant, )*
        }

        impl ParseError {
            /// Every parse error, in the order of the standard's table.
            pub const ALL: &'static [ParseError] = &[ $( ParseError::$variant, )* ];

            /// The standard's kebab-case code, e.g. `"eof-in-tag"`.
            pub fn code(self) -> &'static str {
                match self {
                    $( ParseError::$variant => $code, )*
                }
            }

            /// The error with the given kebab-case code, if there is one.
            pub fn from_code(code: &str) -> Option<ParseError> {
                match code {
                    $( $code => Some(ParseError::$variant), )*
                    _ => None,
                }
            }
        }
    };
}

parse_errors! {
    /// `<!-->` or `<!--->`.
    AbruptClosingOfEmptyComment => "abrupt-closing-of-empty-comment",
    /// `>` inside a DOCTYPE public identifier.
    AbruptDoctypePublicIdentifier => "abrupt-doctype-public-identifier",
    /// `>` inside a DOCTYPE system identifier.
    AbruptDoctypeSystemIdentifier => "abrupt-doctype-system-identifier",
    /// `&#` or `&#x` without digits.
    AbsenceOfDigitsInNumericCharacterReference => "absence-of-digits-in-numeric-character-reference",
    /// `<![CDATA[` outside foreign content.
    CdataInHtmlContent => "cdata-in-html-content",
    /// Numeric character reference above U+10FFFF.
    CharacterReferenceOutsideUnicodeRange => "character-reference-outside-unicode-range",
    /// A control character (other than whitespace and NULL) in the input stream.
    ControlCharacterInInputStream => "control-character-in-input-stream",
    /// Numeric character reference to a control character.
    ControlCharacterReference => "control-character-reference",
    /// Processing instruction with target `xml` or `xml-stylesheet`.
    DisallowedProcessingInstructionTarget => "disallowed-processing-instruction-target",
    /// An attribute name repeated on one tag; the later attribute is dropped.
    DuplicateAttribute => "duplicate-attribute",
    /// End tag with attributes.
    EndTagWithAttributes => "end-tag-with-attributes",
    /// End tag with a trailing `/`.
    EndTagWithTrailingSolidus => "end-tag-with-trailing-solidus",
    /// End of input right after `<` or `</`.
    EofBeforeTagName => "eof-before-tag-name",
    /// End of input inside a CDATA section.
    EofInCdata => "eof-in-cdata",
    /// End of input inside a comment.
    EofInComment => "eof-in-comment",
    /// End of input inside a DOCTYPE.
    EofInDoctype => "eof-in-doctype",
    /// End of input inside a processing instruction.
    EofInProcessingInstruction => "eof-in-processing-instruction",
    /// End of input inside `<!--` text of a script element.
    EofInScriptHtmlCommentLikeText => "eof-in-script-html-comment-like-text",
    /// End of input inside a tag.
    EofInTag => "eof-in-tag",
    /// Comment closed by `--!>`.
    IncorrectlyClosedComment => "incorrectly-closed-comment",
    /// `<!` not followed by `--`, `DOCTYPE` or `[CDATA[`.
    IncorrectlyOpenedComment => "incorrectly-opened-comment",
    /// Neither `PUBLIC` nor `SYSTEM` after a DOCTYPE name.
    InvalidCharacterSequenceAfterDoctypeName => "invalid-character-sequence-after-doctype-name",
    /// `<?` not followed by an ASCII alpha or `_`.
    InvalidFirstCharacterOfProcessingInstructionTarget => "invalid-first-character-of-processing-instruction-target",
    /// `<` or `</` followed by a character that cannot start a tag name.
    InvalidFirstCharacterOfTagName => "invalid-first-character-of-tag-name",
    /// A processing instruction target with a character other than alphanumerics, `-`, `_`.
    InvalidProcessingInstructionTarget => "invalid-processing-instruction-target",
    /// `=` followed by `>` where an attribute value was expected.
    MissingAttributeValue => "missing-attribute-value",
    /// DOCTYPE without a name.
    MissingDoctypeName => "missing-doctype-name",
    /// `PUBLIC` keyword without an identifier.
    MissingDoctypePublicIdentifier => "missing-doctype-public-identifier",
    /// `SYSTEM` keyword without an identifier.
    MissingDoctypeSystemIdentifier => "missing-doctype-system-identifier",
    /// `</>`.
    MissingEndTagName => "missing-end-tag-name",
    /// DOCTYPE public identifier without quotes.
    MissingQuoteBeforeDoctypePublicIdentifier => "missing-quote-before-doctype-public-identifier",
    /// DOCTYPE system identifier without quotes.
    MissingQuoteBeforeDoctypeSystemIdentifier => "missing-quote-before-doctype-system-identifier",
    /// Character reference not terminated by `;`.
    MissingSemicolonAfterCharacterReference => "missing-semicolon-after-character-reference",
    /// `PUBLIC` directly followed by a quote.
    MissingWhitespaceAfterDoctypePublicKeyword => "missing-whitespace-after-doctype-public-keyword",
    /// `SYSTEM` directly followed by a quote.
    MissingWhitespaceAfterDoctypeSystemKeyword => "missing-whitespace-after-doctype-system-keyword",
    /// `<!DOCTYPE` directly followed by the name.
    MissingWhitespaceBeforeDoctypeName => "missing-whitespace-before-doctype-name",
    /// Two attributes without whitespace between them.
    MissingWhitespaceBetweenAttributes => "missing-whitespace-between-attributes",
    /// DOCTYPE public and system identifiers without whitespace between them.
    MissingWhitespaceBetweenDoctypePublicAndSystemIdentifiers => "missing-whitespace-between-doctype-public-and-system-identifiers",
    /// `<!--` inside a comment.
    NestedComment => "nested-comment",
    /// Numeric character reference to a noncharacter.
    NoncharacterCharacterReference => "noncharacter-character-reference",
    /// A noncharacter in the input stream.
    NoncharacterInInputStream => "noncharacter-in-input-stream",
    /// Self-closing syntax on a non-void HTML element (reported by the tree builder).
    NonVoidHtmlElementStartTagWithTrailingSolidus => "non-void-html-element-start-tag-with-trailing-solidus",
    /// `&#0;`.
    NullCharacterReference => "null-character-reference",
    /// Numeric character reference to a surrogate.
    SurrogateCharacterReference => "surrogate-character-reference",
    /// A surrogate in the input stream (cannot occur with `&str` input).
    SurrogateInInputStream => "surrogate-in-input-stream",
    /// Garbage after the DOCTYPE system identifier.
    UnexpectedCharacterAfterDoctypeSystemIdentifier => "unexpected-character-after-doctype-system-identifier",
    /// `"`, `'` or `<` in an attribute name.
    UnexpectedCharacterInAttributeName => "unexpected-character-in-attribute-name",
    /// `"`, `'`, `<`, `=` or `` ` `` in an unquoted attribute value.
    UnexpectedCharacterInUnquotedAttributeValue => "unexpected-character-in-unquoted-attribute-value",
    /// `=` where an attribute name was expected.
    UnexpectedEqualsSignBeforeAttributeName => "unexpected-equals-sign-before-attribute-name",
    /// U+0000 NULL where the standard does not allow it.
    UnexpectedNullCharacter => "unexpected-null-character",
    /// `<?` while processing instructions are disabled (the standard before processing
    /// instructions were added; see [`Tokenizer::set_processing_instructions`](crate::tokenizer::Tokenizer::set_processing_instructions)).
    UnexpectedQuestionMarkInsteadOfTagName => "unexpected-question-mark-instead-of-tag-name",
    /// `/` inside a tag not directly followed by `>`.
    UnexpectedSolidusInTag => "unexpected-solidus-in-tag",
    /// `&name;` where `name` is not a known character reference.
    UnknownNamedCharacterReference => "unknown-named-character-reference",
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.code())
    }
}

#[cfg(test)]
mod tests {
    use super::ParseError;

    #[test]
    fn codes_round_trip() {
        for &e in ParseError::ALL {
            assert_eq!(ParseError::from_code(e.code()), Some(e));
        }
        assert_eq!(ParseError::EofInTag.code(), "eof-in-tag");
        assert_eq!(ParseError::from_code("no-such-error"), None);
    }
}
