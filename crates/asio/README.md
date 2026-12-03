# tidepool-asio (optional, GPLv3)

ASIO driver support for Tidepool. This crate is licensed under the GNU
General Public License version 3 only ([LICENSE](LICENSE)), unlike the rest
of Tidepool (MIT OR Apache-2.0).

It is **not** part of default builds. To build Tidepool with it:

    cargo build --release -p tidepool-engined --features asio

A build that includes it is distributed under the GPLv3 as a whole.

It talks to ASIO drivers through their published driver interface (no SDK
files are included). It contains a small in-process test driver ("Tidepool
Test ASIO") so the host can be tested without hardware.

ASIO is a trademark and software of Steinberg Media Technologies GmbH.
