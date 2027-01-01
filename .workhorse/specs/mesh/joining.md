---
id: MJN
---

# Joining a mesh

Applies to how a [mesh](overview.md#mesh) begins, and to how a [node](overview.md#node) is admitted to one and leaves it.

## Terminology

### Mesh of one

A mesh that has a single node.

### Canopy node

The node by which Canopy takes part in a mesh.

### Invite

What a signer issues so that one node can join: a [ticket](#ticket), an [invite link](#invite-link) or an [in-person code](#in-person-code).

### Ticket

An invite for a host, which an operator copies from one host to another, or which [Canopy](#bringing-hosts-together) gives to a host.

### Invite link

An invite in the form of a URL, which a person opens on the device that is to join.

### Mesh app

The program that runs a node on a device.

### In-person code

An invite that a signer shows for a device beside it to scan.

## Borrowed terms

| Term | Meaning |
| --- | --- |
| environment | the machines of one Canopy group that share a rank, such as production or test, per Canopy's [groups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/servers/groups.md) (GRP) |

## Meshes of one

A node MUST begin in a mesh of one.
A host MUST draw a [stealth secret](connections.md#stealth-secret) for it from a cryptographically secure random number generator, and a device MUST NOT.
A host in a mesh of one MUST NOT listen on the [mesh port](connections.md#mesh-port) until it issues or redeems an invite.
A device MUST NOT listen on the mesh port, nor issue an invite, until a signer has admitted it.

> [!NOTE]
> Every node is a mesh already, whatever kind it is, so an invite always joins two meshes, however many nodes either has.
> A device needs no stealth secret of its own, since it connects under an invite's and answers nobody until it has joined.

## Invites

An invite MUST carry the [node ID](identity.md#node-id) and addresses of the signer where it is redeemed, a token, and a stealth secret made for that invite alone.
The addresses MUST be all those the signer [announces](connections.md#finding-peers), with any that the person issuing the invite adds.
An invite MUST NOT carry the mesh's stealth secret.
A person issuing an invite chooses the [node type](overview.md#node-type) it admits, which MUST be one the issuing signer may admit.

An invite MUST admit one node, once.
It MUST be redeemable at the one signer it names, and at no other.
An invite is used once the node it admitted has connected under the mesh's own stealth secret.
Until then, that node MAY present the invite again to finish joining, and the signer MUST refuse it to any other.
A ticket MUST admit only a host node, and an invite link or an in-person code only a device node.
A ticket MUST expire one day after it is issued, unless the operator issuing it chooses longer, up to 30 days, and an invite link one week after, by the clock of the signer that redeems it.
A host signer that accepts an invite link from [another signer](#where-an-invite-link-is-redeemed) MUST count the week from when it accepted it.
An in-person code MUST stop working once the signer stops showing it.
The person who issued an invite MUST be able to cancel it.

> [!NOTE]
> A server is often set up in an office and connected days later at its site, which a ticket good for only a day would not allow.
> Two signers that cannot reach each other could not tell whether the other had already accepted an invite, so an invite good at both would admit two nodes.

A node MUST NOT offer an invite that admits more than one node.

### Invite links

Seedling MUST give the invite link to the person who asked for it, and MUST NOT send it to anyone.
Seedling MUST generate a PIN at random for each invite link, and MUST show it to the person who asked for the link, apart from the link.
The PIN MUST NOT appear in the invite link.
The joining person MUST be asked for the PIN.
The signer MUST cancel an invite link after a fixed number of wrong PINs.
Opening an invite link, or fetching its URL, MUST NOT use it up.
The token and stealth secret in an invite link MUST be in a part of the URL that is not sent when the URL is fetched.

#### Invite page

The web address of every invite link MUST be `https://canopy.bes.au/mesh/join`, whichever mesh it is for, apart from the part that is not sent.
Canopy MUST serve a page there that tells a person how to install the [mesh app](#mesh-app) on the device it is opened on, and opens the app with the invite.
The page MUST offer the app from Canopy itself, wherever the device can install one that way.
The page MUST NOT send any part of the invite anywhere, and MUST NOT ask for the PIN.
The mesh app MUST ask for the PIN itself.
On a device that has the mesh app, an invite link that is opened or scanned MUST open the app without needing the page.

> [!NOTE]
> An app can take over only web addresses fixed when it is built, so a deployment cannot have an address of its own.
> The page learns nothing of the invite or the mesh, so a mesh that Canopy takes no part in uses it too.
> Whoever controls the page could read an invite, but could not use it without the PIN.
> A person who had to install the app first opens the invite link again, which has not been used up.

#### Where an invite link is redeemed

An invite link MUST name the mesh's [Canopy node](#canopy-nodes) as the place it is redeemed, where the signer issuing it can reach that node.
Otherwise, one issued by a host signer MUST name that host signer, and one issued by a device signer MUST name a host signer that it can reach and that accepts it.
Where there is none, it MUST name the device signer itself, and the device MUST tell the person issuing it that the device has to be on and reachable when the invite link is used.
A host signer holding an invite link for another signer MUST admit only a node that the other may admit, and MUST cancel the invite link when it stops [trusting](trust.md#trusted-nodes) that signer.

> [!NOTE]
> Whoever finds or intercepts an invite link cannot join with it alone, as long as the PIN is sent another way.
> Someone standing at the screen can scan the invite link and read the PIN together, since nothing is sent.
> A ticket has no PIN, since an operator copies it from one host to another.
> A phone is often asleep or off when someone opens its invite link.
> The Canopy node can be reached from any network, and not only from the site of the server that issued the invite link.

### In person

A signer MUST admit one node for each in-person code, and only once the person holding the signer has confirmed the node that is asking.
Once it has admitted a node, the signer MUST show a new in-person code for the next person, until the person holding the signer stops.
Joining in person MUST work with no server and no internet, between two devices that can reach each other.

## Admission

A joining node connects to the signer an invite names, under the invite's stealth secret, and presents the token and its own identity.
The signer MUST refuse it when the token is not one it holds, or the invite is used, cancelled, expired or held for another node, or the PIN is wrong, or it holds a [removal](trust.md#removal) of the joining node by a node it trusts.

On admitting a node, the signer MUST sign an [admission](trust.md#admission) of it, and MUST give it the mesh's stealth secret and the [membership statements](trust.md#membership-statement) it is to keep.
Where the node is a device, the signer MUST also tell it which host node [to follow](trust.md#hosts-a-device-trusts).
Where the node joined by an [invite link](#invite-links) that another signer had issued, the admission MUST name that signer too.
The signer MUST send these only over the encrypted connection, and only after it has accepted the invite.
A node that is already trusted in the mesh MUST be given the same, and MUST keep its identity and its [node type](overview.md#node-type).

> [!NOTE]
> A node that was away while the [stealth secret](connections.md#rotation) changed comes back this way, whatever type the invite was issued for.

## Joining two hosts

When one host redeems a ticket that another issued, each MUST [admit](trust.md#admission) the other.
The issuing host MUST admit the redeeming one with the [node type](overview.md#node-type) the ticket gives, and the redeeming host MUST admit the issuing one as a host signer.
Whatever nodes each trusted, the nodes of both then come to [trust](trust.md#trusted-nodes) one another as the statements reach them.

> [!NOTE]
> Joining a server to a mesh and merging two meshes are therefore the same thing, and nobody already in either has to do anything.
> It does not matter which side issues the ticket.

Before either admits the other, each MUST tell the other which host nodes it trusts, how many device nodes it trusts, and the [environment](#canopy-nodes) its mesh is of, where it is of one.
Both MUST refuse where their meshes are of different environments, and the runtime MUST tell the operator so.
The redeeming host MUST refuse a ticket for a host member while it trusts any other node.
Where the redeeming host already trusts other host nodes, and the other side trusts host nodes besides itself that the redeeming host does not, the redeeming host MUST show its operator those hosts, or how many more there are where it [has no room to list them all](../interface/mesh.md#long-lists), and MUST go on only once they confirm.
It MUST NOT ask its operator where there are none.

> [!NOTE]
> Two meshes that have been joined can be separated only by removing hosts [one at a time](trust.md#removing-a-host-node), so this is what keeps a test mesh from being joined to production by mistake.
> A host that was away while the [stealth secret](connections.md#rotation) changed comes back by a ticket from its own mesh, where its operator has nothing to decide.
> Nobody can override the refusal: a server that is in the wrong environment is moved in Canopy.

A host that trusted no other node before it joined MUST remove each host node that the other host has removed, without asking its operator, and MUST show them those removals, or how many more there are where it [has no room to list them all](../interface/mesh.md#long-lists).

> [!NOTE]
> Otherwise a new server would trust every server that had ever been removed from the mesh until its operator had confirmed each one.
> Where both sides had other nodes, each side's operators are asked about the other's removals as about any others.

### Stealth secrets of two meshes

A host that trusted no other node MUST take the other's [stealth secret](connections.md#stealth-secret), and discard its own.
Where neither trusted any other node, they MUST take the issuing host's.
Where both did, both MUST take whichever is the [current one of the two](connections.md#rotation), and the host whose secret it is MUST sign a statement of it, so that the nodes of the other mesh come to hold it.

> [!NOTE]
> Each side goes on accepting its former secret for as long as it would after a [rotation](connections.md#rotation), so a server that was away while two meshes joined still finds its peers.

## Joining through Canopy

While a host is [enrolled](../runtime/canopy.md#enrolled) in Canopy, the runtime MUST report its node ID and node type to Canopy, in the [Seedling detail](../runtime/canopy-reporting.md#seedling-detail).

### Canopy nodes

Canopy MUST run a [Canopy node](#canopy-node) for each [environment](#borrowed-terms) that has an enrolled host, each with an [identity key](identity.md#identity-keys) of its own and beginning in a mesh of its own.
A Canopy node is an ordinary [host signer](overview.md#node-types), and its operator is an administrator of Canopy.
What this area requires of a host signer is required of it too, and every other node MUST treat it as it does any other host signer.
A Canopy node MUST appear to its peers as one node, however many of Canopy's processes serve it.

A Canopy node MUST accept mesh connections from the internet, and MUST [announce](connections.md#finding-peers) a DNS name at which it does.
Canopy MUST NOT relay from one mesh to another, nor tell the nodes of one that it is in another.
Canopy MUST give its node a [relay cost](relaying.md#path-choice) of 10.

A Canopy node MUST give its environment, as an identifier that Canopy never gives to another, in every [membership statement](trust.md#membership-statement) it signs.
Canopy MUST keep an environment's identifier the same for as long as the environment exists, including where its Canopy node is replaced.
A node that is not a Canopy node MUST NOT give one.
A node MUST take a host signer it trusts to be a Canopy node where a statement by it gives an environment, and MUST take its own mesh to be of that environment.
While a host trusts Canopy nodes of more than one environment, the runtime MUST hold a [`mesh_environments_mixed`](../runtime/faults.md#mesh-faults) fault.

> [!NOTE]
> Canopy works by environment and not by the whole group, so that it never puts a test server in a mesh with production.
> Two meshes can still come to be of different environments where they were joined before either was connected to Canopy, or while some of their hosts were out of reach.
> A mesh works without Canopy between the nodes that can reach one another.
> With it, every node that can reach the internet can reach every other through the Canopy node, which [relays](relaying.md) without being able to read what it carries.
> To the mesh it is one more host signer, which can do whatever any other can, and which its hosts can remove as they can any other.
> Canopy is reached over the internet, so the relay cost has a server closer by chosen before it.

### Bringing hosts together

Canopy MUST give a [ticket](#ticket) issued by the Canopy node to each enrolled host of its environment that the Canopy node does not trust, or that is not known to hold the mesh's current [stealth secret](connections.md#stealth-secrets).
The ticket MUST admit a host signer, and MUST be redeemable only by the node ID the host has reported.
Canopy MUST give it to that host alone, in its answer to a request the host has authenticated.

The runtime MUST redeem a ticket from Canopy without asking an operator anything, and the two then join as [any two hosts](#joining-two-hosts) do.
Where that is refused because the host's mesh is of another environment, the runtime MUST hold a [`mesh_environments_mixed`](../runtime/faults.md#mesh-faults) fault.
The runtime MUST NOT redeem a ticket from Canopy while its host has removed a Canopy node, until an operator asks it to.

Canopy refuses a node ID from a host that has reported another, until an administrator of Canopy allows it.

> [!NOTE]
> The host always opens the connection, so nothing has to be able to reach the host from outside.
> Hosts that already had a mesh bring the whole of it with them, so two meshes of one environment become one.
> A signer [refuses](#admission) a node that a node it trusts has removed, so a server that has been removed is not brought back by its next ticket, nor can it make a new identity and have itself admitted again.
> Every host joins as a host signer so that any of them can admit another while Canopy cannot be reached.

### Meshes that lose their hosts

A Canopy node MUST stay in its mesh while no host of that mesh can be reached, and after every host of that mesh has been unenrolled.
It MUST [leave](#leaving) once every other host node of the mesh has [departed](trust.md#departure) or been removed, or when an administrator of Canopy asks.

> [!NOTE]
> A mesh whose other host signers are all lost goes on working for the nodes that are left.
> Once a replacement server is enrolled, the Canopy node admits it to that same mesh, and the devices trust it without joining again.
> A mesh that has no Canopy node, and no host signer left, can take in no more servers.

## Leaving

An operator MAY make a host leave its mesh.
The host MUST sign its [departure](trust.md#departure), and MUST then begin a new mesh of one with a new identity key and stealth secret.
It MUST discard the identity keys, membership statements, addresses and stealth secrets of the mesh it left.
It MUST stop exposing the services an operator had exposed, until an operator exposes them again, and so MUST a host that [discards a node it cannot read](process.md#unreadable-state).
It MUST NOT redeem a ticket from [Canopy](#bringing-hosts-together) again until an operator asks it to.

> [!NOTE]
> A departure is for good, so a host that comes back is a new node.
> Services stop being exposed because access given to every node of one mesh was not meant for the nodes of the next.
