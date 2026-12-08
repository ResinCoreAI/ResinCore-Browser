// Subset of the HTML Standard (https://html.spec.whatwg.org/#the-location-interface): the
// read side (WP-W1). Navigation through `location` (`assign`, `replace`, setting `href`)
// is WP-W3. Simplified: `href` is not a stringifier (`toString()` is an operation).

[Exposed=Window]
interface Location {
  readonly attribute USVString href;
  readonly attribute USVString origin;
  readonly attribute USVString protocol;
  readonly attribute USVString host;
  readonly attribute USVString hostname;
  readonly attribute USVString port;
  readonly attribute USVString pathname;
  readonly attribute USVString search;
  readonly attribute USVString hash;
  USVString toString();
};
