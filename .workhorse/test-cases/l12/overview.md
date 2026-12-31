# Test cases: many mesh nodes sharing one port

Automated scenarios for this card, from How it is tested in the plan.

## Several nodes on one port

- [x] Two nodes in different meshes on one port are each reached under their own secret, and neither shows any sign of the other (verifies spec: MWIR)
- [x] Two nodes on one port that hold the same secret are told apart by the node tag (verifies spec: MWIR)
- [x] A second node with an identity already on the port is refused
- [x] A node added, closed, and added again while a transfer runs on another, which carries on without a pause
- [x] A node that closes during a handshake leaves nothing open

## Nothing passing between nodes

- [x] A packet relayed to one node and made under another's secret gets no answer (verifies spec: MWIR)
- [x] A packet recorded from one node's connection and sent over another node's path has nothing go out over that path
- [x] A flood under one mesh's secret leaves another mesh's node still taking connections
- [x] A node with a full relay queue doesn't cost a node beside it any packets

## First packets

- [x] The secret mark and the node tag match vectors made by another implementation (verifies spec: MWIR)
- [x] Rubbish costs no trial decryption, however many secrets are accepted, and a real connection ID on rubbish costs one
- [x] Only a 20-byte connection ID opens a connection (verifies spec: MWIR)

## State and saving

- [x] A change that can't be saved changes nothing (verifies spec: MPRC)
- [x] A statement that can't be read has nothing sent past it until it can, while a service on the same connection carries on
- [x] A statement dropped between listing and reading is passed over
- [x] The store gives back each kind of statement by its ID

## Limits

- [x] A stranger holding the secret can have no more than a few MiB waiting on a connection until it is trusted
- [x] An admission by ticket fits within what a stranger is allowed
- [x] A peer whose streams go past the limit for their kind has them all read in the end
- [x] A held-statements summary that is too long is taken as one that can't be read, without being read to its end (verifies spec: MWIR)
- [x] Limits that leave no room for the paths a neighbour may have are refused

## Connection IDs

- [ ] Two ports on one address each pass on the other's packets through a whole connection
- [ ] A read from the socket that holds packets for two processes is taken apart
- [ ] A packet with an ID that is nobody's is passed to nobody
- [ ] A port that has stopped reading its socket finishes its transfers on what it is handed

## Several processes as one node

- [ ] Two ports sharing one state, for one node at two addresses, both answer, and neither reports a shared identity through any number of renewals (verifies spec: MIDN)
- [ ] A removal taken in by one process reaches the other
- [ ] Two processes saving at once, where the second works its change out again
- [ ] An identity that is on another machine as well is still reported (verifies spec: MIDN)
- [ ] A counter refusal whose counter storage already holds signs afresh and raises nothing (verifies spec: MIDN)
- [ ] A counter refusal while storage can't be read raises nothing and reports nothing (verifies spec: MIDN)

## Standing by

- [ ] A process standing by stays silent while the home answers
- [ ] It takes over when the home doesn't answer
- [ ] The peers go home again when the program closes the node that took over
