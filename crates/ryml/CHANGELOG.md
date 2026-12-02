# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.2] - 2026-12-02

### Fixed

- Finish double-quoted scalars whose filtered form outgrows the subject from
  the untouched tail instead of filtering the rewritten buffer a second time.
  Scalars mixing `\L` or `\P` with other escapes could be rejected with
  `dquoted scalar filter failed`, or parsed to a different value (`"\n\L\L"`
  became a space and two line separators). The reference C++ implementation
  rejects the same inputs; values, span origins and arena usage are unchanged
  wherever it already parses the document.

## [0.4.1] - 2026-12-01

### Changed

- Speed up growable-tree scalar copies by appending directly to the arena
  rather than zero-initializing the same bytes first. Fixed-tree behavior is
  unchanged.

### Fixed

- Fix a source-position underflow when an empty folded block scalar exits
  through lookahead on a following line. Restore the block indicator's saved
  position instead of applying the following line's metadata.

[Unreleased]: https://github.com/NiceneNerd/ryml/compare/v0.4.2...HEAD
[0.4.2]: https://github.com/NiceneNerd/ryml/releases/tag/v0.4.2
[0.4.1]: https://github.com/NiceneNerd/ryml/releases/tag/v0.4.1
