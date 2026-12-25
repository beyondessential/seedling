#![no_main]
//! Fuzz everything that reads what another node sends. The first byte of the
//! input chooses the decoder, and the rest is what it is given.

use grove::fuzzing;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((decoder, data)) = data.split_first() else {
        return;
    };
    match decoder % 6 {
        0 => fuzzing::cbor(data),
        1 => fuzzing::statement(data),
        2 => fuzzing::certificate(data),
        3 => fuzzing::certificate_extension(data),
        4 => fuzzing::statement_stream(data),
        _ => fuzzing::first_packet(data),
    }
});
