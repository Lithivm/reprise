//! SAP certificate container splitting and RSA parameter extraction.
//!
//! Rust port of hiro/auth/sap_certificate.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

const MAX_CERTIFICATES: usize = 8;
const RSA_OID: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateParameters {
    pub modulus: [u8; 256],
    pub identifier: [u8; 8],
}

/// Split a SAP certificate container into DER certificates and trailing bytes.
pub fn split_chain(data: &[u8]) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
    if data.len() < 6 || data[0] != 1 {
        return Err(Error::new("unsupported SAP certificate container"));
    }
    let count = data[1] as usize;
    if count == 0 || count > MAX_CERTIFICATES {
        return Err(Error::new("unsupported SAP certificate count"));
    }
    let mut offset = 2usize;
    let mut certificates = Vec::with_capacity(count);
    for _ in 0..count {
        if data.len() - offset < 4 {
            return Err(Error::new("truncated certificate length"));
        }
        let length = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        if length == 0 || length > data.len() - offset {
            return Err(Error::new("truncated certificate data"));
        }
        certificates.push(data[offset..offset + length].to_vec());
        offset += length;
    }
    Ok((certificates, data[offset..].to_vec()))
}

struct Tlv<'a> {
    tag: u8,
    value: &'a [u8],
}

fn read_tlv(data: &[u8], pos: usize) -> Result<(Tlv<'_>, usize)> {
    if pos >= data.len() {
        return Err(Error::new("truncated DER certificate"));
    }
    let tag = data[pos];
    let mut cursor = pos + 1;
    if cursor >= data.len() {
        return Err(Error::new("truncated DER certificate"));
    }
    let first = data[cursor];
    cursor += 1;
    let length = if first & 0x80 == 0 {
        first as usize
    } else {
        let count = (first & 0x7F) as usize;
        if count == 0 || count > 4 || cursor + count > data.len() {
            return Err(Error::new("truncated DER certificate"));
        }
        let mut length = 0usize;
        for _ in 0..count {
            length = (length << 8) | data[cursor] as usize;
            cursor += 1;
        }
        length
    };
    if cursor + length > data.len() {
        return Err(Error::new("truncated DER certificate"));
    }
    Ok((
        Tlv {
            tag,
            value: &data[cursor..cursor + length],
        },
        cursor + length,
    ))
}

fn children(data: &[u8]) -> Result<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let (tlv, next) = read_tlv(data, pos)?;
        out.push(tlv);
        pos = next;
    }
    Ok(out)
}

fn strip_integer(value: &[u8]) -> &[u8] {
    let mut index = 0;
    while index < value.len() && value[index] == 0 {
        index += 1;
    }
    &value[index..]
}

/// Parse the leaf certificate serial and RSA modulus from a SAP certificate container.
pub fn certificate_parameters(data: &[u8]) -> Result<CertificateParameters> {
    let (chain, _trailing) = split_chain(data)?;
    let leaf = chain
        .last()
        .ok_or_else(|| Error::new("SAP certificate chain is empty"))?;
    let (outer, end) = read_tlv(leaf, 0)?;
    if outer.tag != 0x30 || end != leaf.len() {
        return Err(Error::new("SAP certificate is not a DER sequence"));
    }
    let cert_children = children(outer.value)?;
    if cert_children.len() < 3 || cert_children[0].tag != 0x30 {
        return Err(Error::new("SAP certificate is missing its TBSCertificate"));
    }
    let tbs_children = children(cert_children[0].value)?;
    let first = if tbs_children.first().map(|c| c.tag) == Some(0xA0) {
        1
    } else {
        0
    };
    if tbs_children.len() < first + 6 {
        return Err(Error::new("SAP certificate TBSCertificate is truncated"));
    }
    let serial = &tbs_children[first];
    if serial.tag != 0x02 {
        return Err(Error::new("SAP certificate serial is invalid"));
    }
    let raw_serial = strip_integer(serial.value);
    let serial_bytes: Vec<u8> = if raw_serial.is_empty() {
        vec![0]
    } else {
        raw_serial.to_vec()
    };
    let mut serial_padded = [0u8; 8];
    if serial_bytes.len() >= 8 {
        serial_padded.copy_from_slice(&serial_bytes[..8]);
    } else {
        serial_padded[8 - serial_bytes.len()..].copy_from_slice(&serial_bytes);
    }

    let spki = &tbs_children[first + 5];
    if spki.tag != 0x30 {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let spki_children = children(spki.value)?;
    if spki_children.len() < 2 || spki_children[0].tag != 0x30 {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let alg_children = children(spki_children[0].value)?;
    let is_rsa = alg_children
        .first()
        .filter(|oid| oid.tag == 0x06)
        .map(|oid| oid.value == RSA_OID)
        .unwrap_or(false);
    if !is_rsa {
        return Err(Error::new("SAP certificate key must be RSA"));
    }
    if spki_children[1].tag != 0x03 || spki_children[1].value.is_empty() {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let bit_string = spki_children[1].value;
    if bit_string[0] != 0 {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let (rsa_seq, rsa_end) = read_tlv(&bit_string[1..], 0)?;
    if rsa_seq.tag != 0x30 || rsa_end != bit_string.len() - 1 {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let rsa_children = children(rsa_seq.value)?;
    if rsa_children.len() < 2 || rsa_children[0].tag != 0x02 || rsa_children[1].tag != 0x02 {
        return Err(Error::new("SAP certificate public key is invalid"));
    }
    let exponent = strip_integer(rsa_children[1].value);
    if exponent != [0x01, 0x00, 0x01] {
        return Err(Error::new("unsupported SAP certificate exponent"));
    }
    let modulus = strip_integer(rsa_children[0].value);
    if modulus.len() != 256 || modulus[0] & 0x80 == 0 {
        return Err(Error::new("SAP certificate key must be 2048-bit"));
    }
    Ok(CertificateParameters {
        modulus: modulus.try_into().unwrap(),
        identifier: serial_padded,
    })
}
