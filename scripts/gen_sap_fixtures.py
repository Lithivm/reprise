"""Generate SAP certificate and vector fixtures from hiro."""
from __future__ import annotations

import datetime
import json
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from cryptography import x509  # noqa: E402
from cryptography.hazmat.primitives import hashes, serialization  # noqa: E402
from cryptography.hazmat.primitives.asymmetric import rsa  # noqa: E402
from cryptography.x509.oid import NameOID  # noqa: E402

from hiro.auth import sap, sap_certificate, sap_core, sap_initial, sap_session, sap_signing  # noqa: E402
from hiro.auth.backend import aes_multiply, expand_aes128_key  # noqa: E402
from hiro.auth.sap_session import (  # noqa: E402
    DECODER_CONSTANTS,
    mac_control_program,
    mac_parameters,
    prepare_mac_pair_sums,
    recover_mac_key_from_second_words,
)

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "reprise-auth" / "tests" / "fixtures"


def pattern(length: int, seed: int, step: int) -> bytes:
    return bytes((seed + i * step) & 0xFF for i in range(length))


def make_certificate_container() -> tuple[bytes, bytes]:
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "reprise-sap-test")])
    now = datetime.datetime(2024, 1, 1, tzinfo=datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(0x1122334455667788)
        .not_valid_before(now)
        .not_valid_after(now + datetime.timedelta(days=30))
        .sign(key, hashes.SHA256())
    )
    der = cert.public_bytes(serialization.Encoding.DER)
    container = bytes([1, 1]) + len(der).to_bytes(4, "big") + der
    return container, der


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    container, _der = make_certificate_container()
    (OUT / "sap_cert_container.bin").write_bytes(container)
    params = sap_certificate.certificate_parameters(container)

    entropy = sap.SapEntropy(
        initial=pattern(104, 0x11, 7),
        profile=pattern(33, 0x22, 5),
        certificate=bytes(range(1, 17)),
    )
    session = sap.SapSession(container, entropy, 66)

    profile_info = sap.make_profile_info(entropy.profile)
    profile_key = pattern(16, 0x31, 3)
    ticket = pattern(159, 0x41, 5)
    blob = sap.make_session_blob(sap.make_profile_certificate(), profile_info, profile_key, ticket, 66)

    vectors: dict[str, object] = {}
    vectors["cert_modulus"] = params.modulus.hex()
    vectors["cert_identifier"] = params.identifier.hex()
    vectors["session_request"] = session.request.hex()
    vectors["profile_info"] = profile_info.hex()
    vectors["profile_certificate"] = sap.make_profile_certificate().hex()
    vectors["session_blob"] = blob.hex()

    key = pattern(20, 0x51, 3)
    iv = pattern(16, 0x61, 3)
    loader_key = pattern(16, 0x71, 3)
    payload_nonce = pattern(16, 0x81, 3)
    transport_key = pattern(16, 0x91, 3)
    auth_key = pattern(20, 0xA1, 3)
    rsa_block = bytes([0]) + pattern(255, 0xC1, 5)
    vectors["encrypt_initial_payload"] = sap_initial.encrypt_initial_payload(
        loader_key, payload_nonce, sap.PAYLOAD_PADDING, transport_key, iv, 66
    ).hex()
    vectors["mgf1"] = sap_initial.mgf1_sha1(b"sap-mgf-seed", 100).hex()
    oaep_message = pattern(33, 0x23, 7)
    oaep_seed = pattern(20, 0x33, 11)
    vectors["encode_oaep"] = sap_initial.encode_initial_oaep(oaep_message, oaep_seed).hex()
    vectors["assemble_initial_request"] = sap_initial.assemble_initial_request(
        params.identifier, rsa_block, iv,
        bytes.fromhex(vectors["encrypt_initial_payload"]), auth_key
    ).hex()
    vectors["rsa_public"] = sap_initial.rsa_public(rsa_block, params.modulus, 65537).hex()

    nonce = pattern(16, 0xB1, 7)
    body = b'sap request body\x00\x01\x02'
    signing_key = pattern(16, 0xD1, 3)
    vectors["request_digest"] = sap_signing.request_digest(blob, body).hex()
    vectors["authenticator_message"] = sap_signing.authenticator_message(blob, body).hex()
    vectors["request_authenticator"] = sap_signing.request_authenticator(
        signing_key, nonce, blob, body
    ).hex()
    vectors["assemble_signature"] = sap_signing.assemble_signature(
        nonce, bytes.fromhex(vectors["request_authenticator"]), blob
    ).hex()
    vectors["sign_request"] = sap_signing.sign_request(signing_key, nonce, blob, body).hex()

    stream_input = pattern(16, 0xE1, 9)
    state = sap_core.initial_state()
    outputs = []
    for byte in stream_input:
        out, state = sap_core.decode_key_stream_byte(state, byte)
        outputs.append(out)
    vectors["key_stream_output"] = bytes(outputs).hex()
    vectors["key_stream_final_state"] = [state.first, state.second, state.third, state.fourth]

    material_input = pattern(1248, 0x0F, 13)
    loader = sap_core.KeyMaterialParameters(
        key=pattern(16, 0x1F, 3), iv=pattern(16, 0x2F, 5),
        input_mask=pattern(16, 0x3F, 7), output_mask=pattern(16, 0x4F, 9),
    )
    vectors["decode_key_material"] = sap_core.decode_key_material(material_input, loader).hex()
    vectors["decode_key_material_blocks"] = sap_core.decode_key_material_blocks(
        material_input, loader
    ).hex()

    field = pattern(576, 0x22, 11)
    masks = pattern(2304, 0x33, 5)
    pool = prepare_mac_pair_sums(field, masks)
    program = mac_control_program(field)
    pars = mac_parameters(DECODER_CONSTANTS)
    vectors["mac_word_bias"] = pars.word_bias.hex()
    vectors["mac_control_program"] = bytes(v for row in program for v in row).hex()
    vectors["mac_pair_sums"] = pool.hex()

    schedule = expand_aes128_key(signing_key)
    observed = [bytes(schedule[9 - i][4:8]) for i in range(8)]
    vectors["observed_words"] = [w.hex() for w in observed]
    vectors["recovered_mac_key"] = recover_mac_key_from_second_words(observed).hex()

    (OUT / "sap_vectors.json").write_text(json.dumps(vectors, indent=1), encoding="utf-8")
    print("wrote sap fixtures and", len(vectors), "vectors")


if __name__ == "__main__":
    main()
