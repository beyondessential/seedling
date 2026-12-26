---
id: MJN
---

# Joining a mesh

Applies to how a [mesh](overview.md#mesh) begins, and to how a [node](overview.md#node) is admitted to one and leaves it.

## Terminology

### Mesh ID

The identifier of a mesh, drawn at random.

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

A node MUST begin in a mesh of one, with a mesh ID it draws from a cryptographically secure random number generator, and MUST name that mesh in the statements it signs.
A host MUST also draw a [stealth secret](connections.md#stealth-secret) in the same way, and a device MUST NOT.
A host in a mesh of one MUST NOT listen on the [mesh port](connections.md#mesh-port) until it issues or redeems an invite.
A device MUST NOT listen on the mesh port, nor issue an invite, until a signer has admitted it.
A node MUST discard the mesh ID it drew once it is admitted.

> [!NOTE]
> Every node is a mesh already, whatever kind it is, so an invite brings a mesh of one into another mesh, and two meshes of several nodes are [merged](restructuring.md).
> A device has a mesh ID before it joins only so that the statements it signs are made the same way a host's are, and the signer [disregards](#admission) it.
> A device needs no stealth secret of its own, since it connects under an invite's and answers nobody until it has joined.
> A device approves nothing of its own, unlike a host, which [approves itself](overview.md#node-types) as a host signer.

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
A host signer holding an invite link for another signer MUST admit only a node that the other may admit, and MUST cancel the invite link when it applies a [distrust entry](trust.md#distrust-entries) against that signer.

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
The signer MUST refuse it when the token is not one it holds, or the invite is used, cancelled, expired or held for another node, or the PIN is wrong, or it applies a [distrust entry](trust.md#distrust-entries) against the joining node.
The signer MUST disregard the mesh the joining node names.

On admitting a node, the signer MUST sign an [approval](trust.md#approval) of it, and MUST give it the mesh ID, the mesh's stealth secret, the approvals that show its [trust roots](trust.md#trust-roots), and the trust and distrust lists it is to keep.
The signer MUST send these only over the encrypted connection, and only after it has accepted the invite.
A node that is already trusted in the mesh MUST be given the same, and MUST keep its identity, its [node type](overview.md#node-type) and the approvals of it.

> [!NOTE]
> A node that was away while the [stealth secret](connections.md#rotation) changed comes back this way, whatever type the invite was issued for.

## Joining two hosts

When one host redeems a ticket that another issued, the two hosts MUST settle between themselves which mesh results, from the number of nodes each knows of in its own mesh:

| issuing host's mesh | redeeming host's mesh | result |
| --- | --- | --- |
| one node | one node | the issuing host's mesh |
| several nodes | one node | the issuing host's mesh |
| one node | several nodes | the redeeming host's mesh, or refused where the redeeming host is not a host signer |
| several nodes | several nodes | refused, with the operator told that the meshes have to be [merged](restructuring.md) |

Where both hosts are already in the same mesh, redeeming a ticket MUST NOT change either's mesh.
The issuing host MUST then give the redeeming one the mesh's current stealth secret, and MUST admit the [identity](identity.md#several-identities) it presents where that identity is new.

The host that changes mesh MUST be admitted by the other as any joining node is, and MUST discard its former mesh ID and stealth secret.
Where that is the issuing host, the operator redeeming the ticket chooses its [node type](overview.md#node-type), unless it is a [Canopy node](#canopy-nodes).
The runtime MUST tell an operator who issues a ticket from a mesh of one that their host may join the other's mesh.
A host MUST NOT issue or redeem an invite while it is changing mesh.

> [!NOTE]
> Only the two hosts take part, because others could disagree about the sizes while they cannot reach one another.

## Joining through Canopy

While a host is [enrolled](../runtime/canopy.md#enrolled) in Canopy, the runtime MUST report its node ID, node type and mesh ID to Canopy, and whether it is in a mesh of one, in the [Seedling detail](../runtime/canopy-reporting.md#seedling-detail).

### Canopy nodes

Canopy MUST run a [Canopy node](#canopy-node) for each [environment](#borrowed-terms) that has an enrolled host, each with an [identity key](identity.md#identity-keys) of its own and beginning in a mesh of its own.
A Canopy node is a [host signer](overview.md#node-types), and its operator is an administrator of Canopy.
What is required of a host node is required of it too, except as this area sets out for Canopy nodes.
A Canopy node MUST appear to its peers as one node, however many of Canopy's processes serve it.

A Canopy node MUST accept mesh connections from the internet, and MUST [announce](connections.md#finding-peers) a DNS name at which it does.
Canopy MUST NOT relay from one mesh to another, nor tell the nodes of one that it is in another.
A Canopy node MUST NOT use a [service](services.md) of another node.
It MUST NOT sign a [split or merge](restructuring.md), [rotate or end](connections.md#rotation) a stealth secret, nor sign a [distrust entry](trust.md#distrust-entries) other than against a [device not heard from for a year](trust.md#devices-not-heard-from-for-a-year).

> [!NOTE]
> Canopy works by environment and not by the whole group, so that it never puts a test server in a mesh with production.
> A mesh works without Canopy between the nodes that can reach one another.
> With it, every node that can reach the internet can reach every other through the Canopy node, which [relays](relaying.md) without being able to read what it carries.
> To the mesh it is one more host signer, which its hosts can distrust as they can any other.

### Bringing hosts together

Canopy MUST give a [ticket](#ticket) issued by the Canopy node to each enrolled host of its environment that is not in the same mesh, or that is not known to hold that mesh's current [stealth secret](connections.md#stealth-secrets).
The ticket MUST admit a host signer, and MUST be redeemable only by the node ID the host has reported.
Canopy MUST give it to that host alone, in its answer to a request the host has authenticated.
Canopy MUST give tickets to hosts that are in meshes of several nodes before those in meshes of one.

The runtime MUST redeem a ticket from Canopy without an operator asking, and which mesh results is settled as for [any two hosts](#joining-two-hosts).
Where the Canopy node is the one to change mesh, the host MUST admit it as a host signer.
Where the two meshes have to be [merged](restructuring.md), Canopy shows its administrators which hosts are in which.
The runtime MUST NOT redeem a ticket from Canopy while its node applies a distrust entry against a Canopy node, until an operator asks it to.

The Canopy node MUST NOT admit a node that it holds a distrust entry against, whether or not the entry has been confirmed.
Canopy refuses a node ID from a host that has reported another, until an administrator of Canopy allows it.

> [!NOTE]
> The host always opens the connection, so nothing has to be able to reach the host from outside.
> The first hosts of an environment join the Canopy node's mesh, and hosts that already had a mesh take the Canopy node into theirs.
> A server that has been distrusted cannot make a new identity and have itself admitted again.
> Every host joins as a host signer so that any of them can admit another while Canopy cannot be reached.

### Meshes that lose their hosts

A Canopy node MUST stay in its mesh while no host of that mesh can be reached, and after every host of that mesh has been unenrolled.
It MUST [leave](#leaving) once every other host node of the mesh has [departed](trust.md#departure) or is distrusted, or when an administrator of Canopy asks.

> [!NOTE]
> A mesh whose other host signers are all lost goes on working for the nodes that are left.
> Once a replacement server is enrolled, the Canopy node admits it to that same mesh, and the devices trust it without joining again.
> A mesh that has no Canopy node, and no host signer left, can take in no more servers.

## Leaving

An operator MAY make a host leave its mesh.
The host MUST announce its [departure](trust.md#departure), and MUST then begin a new mesh of one with a new identity key, mesh ID and stealth secret.
It MUST discard the identity keys, lists, addresses and stealth secrets of the mesh it left.
It MUST stop exposing the services an operator had exposed, until an operator exposes them again.
It MUST NOT redeem a ticket from [Canopy](#bringing-hosts-together) again until an operator asks it to.

> [!NOTE]
> A departure is for good, so a host that comes back is a new node.
> Services stop being exposed because access given to every node of one mesh was not meant for the nodes of the next.
