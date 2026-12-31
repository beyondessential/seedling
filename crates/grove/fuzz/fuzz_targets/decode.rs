#![no_main]
//! Fuzz everything that reads what another node sends. The first byte of the
//! input chooses the decoder, and the rest is what it is given.

use grove::fuzzing;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((decoder, data)) = data.split_first() else {
        return;
    };
    match decoder % 15 {
        0 => fuzzing::cbor(data),
        1 => fuzzing::statement(data),
        2 => fuzzing::certificate(data),
        3 => fuzzing::certificate_extension(data),
        4 => fuzzing::statement_stream(data),
        5 => fuzzing::held_statements(data),
        6 => fuzzing::admission(data),
        7 => fuzzing::ticket(data),
        8 => fuzzing::typed(data),
        9 => fuzzing::beacon(data),
        10 => fuzzing::first_packet(data),
        11 => fuzzing::service(data),
        12 => fuzzing::relaying(data),
        13 => fuzzing::connection_id(data),
        _ => fuzzing::compressed_traffic(data),
    }
});
