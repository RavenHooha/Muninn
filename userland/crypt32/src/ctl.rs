//! A certificate trust list: the subjects it names.
//!
//! Windows' list of certificates it refuses (`DisallowedCertEncodedCtl`)
//! is a CTL - a PKCS#7 SignedData whose content is a CertificateTrustList
//! naming certificates by an identifier. Only the identifiers are read.
//! The list's own signature is not checked, and does not need to be: the
//! list is only ever used to refuse certificates, so a forged one could
//! refuse more and never trust more.

use crate::asn1::{self, Reader};
use alloc::vec::Vec;

const SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];

/// The subject identifiers, or None when the list is not one.
pub fn subjects(der: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut outer = Reader::new(der);
    let mut info = outer.sequence()?;
    if info.expect(asn1::OID)? != SIGNED_DATA {
        return None;
    }
    let mut explicit = Reader::new(info.expect(0xA0)?);
    let mut signed = explicit.sequence()?;
    signed.expect(asn1::INTEGER)?;
    signed.expect(asn1::SET)?;
    let mut encapsulated = signed.sequence()?;
    encapsulated.expect(asn1::OID)?;
    let content = encapsulated.expect(0xA0)?;
    // The content is the list itself, or the list wrapped in an OCTET
    // STRING; both are seen.
    let mut r = Reader::new(content);
    let element = r.element()?;
    let list_body = match element.tag {
        asn1::SEQUENCE => element.body,
        asn1::OCTET_STRING => {
            let mut inner = Reader::new(element.body);
            inner.expect(asn1::SEQUENCE)?
        }
        _ => return None,
    };
    let mut fields = Reader::new(list_body);
    fields.expect(asn1::SEQUENCE)?; // subjectUsage
    let _ = fields.maybe(asn1::OCTET_STRING); // listIdentifier
    let _ = fields.maybe(asn1::INTEGER); // sequenceNumber
    let this_update = fields.element()?;
    if this_update.tag != asn1::UTC_TIME && this_update.tag != asn1::GENERALIZED_TIME {
        return None;
    }
    if matches!(fields.peek(), Some(asn1::UTC_TIME) | Some(asn1::GENERALIZED_TIME)) {
        fields.skip()?; // nextUpdate
    }
    fields.expect(asn1::SEQUENCE)?; // subjectAlgorithm
    let mut out = Vec::new();
    if let Some(body) = fields.maybe(asn1::SEQUENCE) {
        let mut subjects = Reader::new(body);
        while !subjects.done() {
            let mut subject = Reader::new(subjects.expect(asn1::SEQUENCE)?);
            out.push(subject.expect(asn1::OCTET_STRING)?.to_vec());
        }
    }
    Some(out)
}
