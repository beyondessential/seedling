//! The certificate by which a node carries its mesh key statement in TLS.

use rcgen::{CertificateParams, CustomExtension, DistinguishedName, DnType};
use rustls::pki_types::CertificateDer;
use snafu::{OptionExt, ResultExt, Snafu};
use x509_parser::{
    asn1_rs::{Oid, oid},
    prelude::{FromDer, X509Certificate},
};

use crate::{
    cbor,
    id::NodeId,
    key::{MeshKey, PublicKey, SignerKey},
    statement::{Content, Invalid, MeshKeyStatement, Statement, decode_passed, encode_passed},
};

/// A private enterprise number of BES's own takes the place of this one, which
/// is set aside for examples, before any mesh is in use. Nodes that differ in it
/// cannot connect.
// spec: MWIR#node-certificates
const STATEMENT_EXTENSION: &[u64] = &[1, 3, 6, 1, 4, 1, 32473, 1, 1];
const STATEMENT_EXTENSION_OID: Oid<'static> = oid!(1.3.6.1.4.1.32473.1.1);

#[derive(Debug, Snafu)]
pub(crate) enum CertificateError {
    #[snafu(display("not an X.509 certificate"))]
    Certificate,
    #[snafu(display("no single statement extension in the certificate"))]
    Extension,
    #[snafu(display("the statement extension does not hold a key and a statement"))]
    Contents,
    #[snafu(display("it is {found}, and not the node this connection is for"))]
    OtherNode { found: NodeId },
    #[snafu(display("its identity key is of an algorithm not known here"))]
    Algorithm,
    #[snafu(display("the statement in the certificate is disregarded: {source}"))]
    Statement { source: Invalid },
    #[snafu(display("the statement in the certificate is limited in a way not known here"))]
    Limited,
    #[snafu(display("the certificate holds a statement of another kind"))]
    Kind,
    #[snafu(display("the certificate is for another mesh key than its statement"))]
    MeshKey,
}

impl CertificateError {
    /// Whether it comes of the two ends running versions that don't work
    /// together.
    // spec: MWIR#versions-that-do-not-work-together
    pub(crate) fn is_of_versions(&self) -> bool {
        match self {
            Self::Algorithm | Self::Limited => true,
            Self::Statement { source } => {
                matches!(source, Invalid::Limited | Invalid::OtherAlgorithm)
            }
            _ => false,
        }
    }
}

// spec: MWIR#node-certificates
pub(crate) fn make(
    key: &MeshKey,
    identity: &PublicKey,
    statement: &Statement,
) -> CertificateDer<'static> {
    holding(
        key,
        encode_passed(Some(identity.encoded()), statement.encoded()),
    )
}

/// A certificate with this in the statement extension.
// spec: MWIR#node-certificates
pub(crate) fn holding(key: &MeshKey, extension: Vec<u8>) -> CertificateDer<'static> {
    let mut parameters = CertificateParams::default();
    parameters.distinguished_name = DistinguishedName::new();
    parameters
        .distinguished_name
        .push(DnType::CommonName, "mesh");
    parameters.not_before = rcgen::date_time_ymd(1970, 1, 1);
    parameters.not_after =
        rcgen::date_time_ymd(9999, 12, 31) + std::time::Duration::from_secs(24 * 60 * 60 - 1);
    parameters.custom_extensions = vec![CustomExtension::from_oid_content(
        STATEMENT_EXTENSION,
        extension,
    )];
    parameters
        .self_signed(&key.pair)
        .expect("nothing in a node certificate can fail to be written")
        .der()
        .clone()
}

/// What a node certificate shows of the node that presents it, once it has
/// proven that it holds the mesh key.
#[derive(Clone, Debug)]
pub(crate) struct Shown {
    pub(crate) identity: PublicKey,
    pub(crate) statement: Statement,
    pub(crate) mesh_key: MeshKeyStatement,
}

/// Read a node certificate, of this node where only that one will do.
// spec: MWIR#handshake-checks
pub(crate) fn read(certificate: &[u8], node: Option<NodeId>) -> Result<Shown, CertificateError> {
    // spec: MWIR#node-certificates
    // The self-signature, dates and names are ignored, as is anything else not
    // read here.
    let (rest, certificate) = X509Certificate::from_der(certificate)
        .ok()
        .context(CertificateSnafu)?;
    if !rest.is_empty() {
        return CertificateSnafu.fail();
    }
    let extension = certificate
        .get_extension_unique(&STATEMENT_EXTENSION_OID)
        .ok()
        .flatten()
        .context(ExtensionSnafu)?;

    if !cbor::is_deterministic(extension.value) {
        return ContentsSnafu.fail();
    }
    let (key, statement) = decode_passed(extension.value).context(ContentsSnafu)?;
    let identity = key.and_then(SignerKey::decode).context(ContentsSnafu)?;
    let found = identity.node_id();
    if node.is_some_and(|node| node != found) {
        return OtherNodeSnafu { found }.fail();
    }
    let SignerKey::Known(identity) = identity else {
        return AlgorithmSnafu.fail();
    };

    let statement = Statement::verify(statement, &identity).context(StatementSnafu)?;
    let Content::MeshKey(mesh_key) = statement.regardless_of_limits() else {
        return KindSnafu.fail();
    };
    if statement.understood().is_none() {
        return LimitedSnafu.fail();
    }
    if mesh_key.key.encoded() != certificate.public_key().raw {
        return MeshKeySnafu.fail();
    }
    let mesh_key = mesh_key.clone();
    Ok(Shown {
        identity,
        statement,
        mesh_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::{Accepted, Algorithm, IdentityKey};

    fn statement(identity: &IdentityKey, key: &MeshKey) -> Statement {
        let accepted = Accepted::default();
        Statement::sign(
            identity,
            Content::MeshKey(MeshKeyStatement {
                counter: 9,
                key: key.public.clone(),
                mesh_algorithms: accepted.mesh,
                identity_algorithms: accepted.identity,
            }),
        )
    }

    // spec: MWIR#node-certificates
    #[test]
    fn a_certificate_carries_the_statement_for_its_key() {
        let identity = IdentityKey::from_seed(&[1; 32]);
        let key = MeshKey::generate(Algorithm::EcdsaP384);
        let statement = statement(&identity, &key);
        let made = make(&key, identity.public(), &statement);

        let shown = read(&made, None).unwrap();
        assert_eq!(shown.identity, *identity.public());
        assert_eq!(shown.statement, statement);
        assert_eq!(shown.mesh_key.key, key.public);

        let (_, certificate) = X509Certificate::from_der(&made).unwrap();
        assert_eq!(
            certificate.version.0, 2,
            "written one lower than it is called"
        );
        assert_eq!(certificate.subject.to_string(), "CN=mesh");
        assert_eq!(certificate.issuer.to_string(), "CN=mesh");
        assert_eq!(certificate.validity.not_before.timestamp(), 0);
        assert_eq!(certificate.validity.not_after.timestamp(), 253_402_300_799);
        assert_eq!(certificate.extensions().len(), 1);
        assert!(!certificate.extensions()[0].critical);
        let signed = aws_lc_rs::signature::UnparsedPublicKey::new(
            &aws_lc_rs::signature::ECDSA_P384_SHA384_ASN1,
            &key.public.encoded()[23..],
        );
        signed
            .verify(
                certificate.tbs_certificate.as_ref(),
                &certificate.signature_value.data,
            )
            .expect("signed by the mesh key");
    }

    // spec: MWIR#handshake-checks
    #[test]
    fn a_statement_for_another_key_is_refused() {
        let identity = IdentityKey::from_seed(&[1; 32]);
        let statement = statement(&identity, &MeshKey::generate(Algorithm::EcdsaP384));
        let made = make(
            &MeshKey::generate(Algorithm::EcdsaP384),
            identity.public(),
            &statement,
        );
        assert!(matches!(read(&made, None), Err(CertificateError::MeshKey)));
    }

    // spec: MWIR#handshake-checks
    #[test]
    fn a_statement_by_another_identity_is_refused() {
        let key = MeshKey::generate(Algorithm::EcdsaP384);
        let statement = statement(&IdentityKey::from_seed(&[1; 32]), &key);
        let made = make(&key, IdentityKey::from_seed(&[2; 32]).public(), &statement);
        assert!(matches!(
            read(&made, None),
            Err(CertificateError::Statement {
                source: Invalid::WrongKey
            })
        ));
    }

    // spec: MIDN#mesh-keys
    #[test]
    fn a_certificate_without_a_statement_is_refused() {
        let key = MeshKey::generate(Algorithm::EcdsaP384);
        let made = CertificateParams::default().self_signed(&key.pair).unwrap();
        assert!(matches!(
            read(made.der(), None),
            Err(CertificateError::Extension)
        ));
        assert!(matches!(
            read(b"", None),
            Err(CertificateError::Certificate)
        ));
    }

    // spec: MWIR#node-certificates
    #[test]
    fn an_extension_in_any_other_form_is_refused() {
        let identity = IdentityKey::from_seed(&[1; 32]);
        let mesh_key = MeshKey::generate(Algorithm::EcdsaP384);
        let statement = statement(&identity, &mesh_key);
        let (key, statement) = (identity.public().encoded(), statement.encoded());
        let length = u16::try_from(key.len()).unwrap().to_be_bytes();
        let made = [&[0x82, 0x59], &length[..], key, statement].concat();
        assert!(read(&holding(&mesh_key, made.clone()), None).is_ok());

        for (what, extension) in [
            ("nothing", vec![]),
            ("no key", [&[0x82, 0xf6], statement].concat()),
            (
                "no statement",
                made[..made.len() - statement.len()].to_vec(),
            ),
            ("a third item", [&[0x83], &made[1..], &[0]].concat()),
            ("more after the array", [&made[..], &[0]].concat()),
            (
                "an indefinite array",
                [&[0x9f], &made[1..], &[0xff]].concat(),
            ),
            (
                "an array length in a longer form",
                [&[0x98, 2], &made[1..]].concat(),
            ),
            (
                "a key length in a longer form",
                [&[0x82, 0x5a, 0, 0], &length[..], key, statement].concat(),
            ),
            (
                "a statement in a longer form",
                [
                    &made[..made.len() - statement.len()],
                    &[0x98, 2],
                    &statement[1..],
                ]
                .concat(),
            ),
        ] {
            let read = read(&holding(&mesh_key, extension), None);
            assert!(matches!(read, Err(CertificateError::Contents)), "{what}");
        }
    }
}
