# Test cases: finding services across the mesh

Grove's scenarios run on its network in memory with paused time, and the console's against a fake session, apart from the last one.

## Narrowing a query

- [x] A query with a name, tags, a protocol, all or none of them is written as the bytes the wire format gives, and read back the same (verifies spec: MWIR)
- [x] An entry that isn't known is ignored, and a known one of another type resets the stream without costing the connection (verifies spec: MWIR)
- [x] A service is found only where its name, protocol and every tag given are the same, a name in another case or cut short finding nothing (verifies spec: MSVC)
- [x] A tag that a query repeats is read as one (verifies spec: MWIR)
- [x] The peer that answers narrows by itself, and shows nothing of a service the asker can't use that would match (verifies spec: MSVC)
- [x] An answer from a peer that ignored the narrowing is narrowed by the asker (verifies spec: MWIR)

## Searching

- [x] Every host node is asked, whether a signer or a member, and no device unless included (verifies spec: MSVC)
- [x] A slow host doesn't hold up the answer of a quick one, and a silent one is given up on after 10 seconds (verifies spec: MSVC)
- [x] A host with no path that is already being sought is named as not asked at once (verifies spec: MSVC)
- [x] A host that let go of its connection for want of a use is connected to and asked (verifies spec: MSVC)
- [x] A host whose answer is longer than is accepted is named as not asked (verifies spec: MSVC)
- [x] Devices are asked only after the last host, each with 10 seconds of its own (verifies spec: MSVC)
- [x] A dormant device is named as not asked, and is sent nothing (verifies spec: MSVC)
- [x] Idle devices that don't answer together are noted in one write (verifies spec: MWIR)
- [x] A search that is dropped after its first answer sends nothing to any device (verifies spec: MSVC)
- [x] A device's search asks its hosts and no other device, even where told to include devices (verifies spec: MSVC)
- [x] A host doesn't ask its own other identities (verifies spec: MSVC)

## Connections

- [x] A connection counts as in use at both ends until a query on it is answered (verifies spec: MCON)
- [x] A host connects to a device it has a use for, and tries again when the first attempt fails (verifies spec: MCON)

## For operators

- [x] A find by name, tag and protocol gives what matches, in order, without services whose names are reserved (verifies spec: MSHM)
- [x] A bad name, a bad tag, 17 tags or an unknown protocol is refused (verifies spec: MSHM)
- [x] A find still succeeds with the only peer stopped, and names it as not asked (verifies spec: MSHM)
- [x] A node with 100,000 services is left out and named, and the others keep theirs (verifies spec: MSHM)
- [x] What is left out of an answer is the same in whatever order nodes answer, and is dropped before the search ends (verifies spec: MSHM)
- [x] The CLI lists who could not be asked whether or not anything is found, says when devices were not asked, and escapes what nodes say (verifies spec: CLI)
- [x] The console begins with everything the hosts offer, and narrows it without asking again (verifies spec: UI)
- [x] The console names a few nodes that could not be asked, and counts and lists many with their mesh names, marking dormant ones (verifies spec: UI)
- [x] The open list of nodes that could not be asked is outside the alert, and its button says what it shows (verifies spec: UI)
- [x] A service that a peer offers twice shows as two rows, and neither outlives narrowing (verifies spec: UI)
- [x] The console never says that no server offers a service while one could not be asked (verifies spec: UI)
- [x] The Mesh page leads to Find services only while other nodes are in the mesh (verifies spec: UI)
- [x] In the real console against the stubbed daemon, an operator goes from the Mesh page to Find services and narrows by a tag (verifies spec: UI)
