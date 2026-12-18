"""Generate provisioning vector fixtures from hiro."""
from __future__ import annotations

import json
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.auth import provisioning, provisioning_hardware, provisioning_messages, provisioning_session  # noqa: E402
from hiro.auth.provisioning_messages import BodyEntropy, CipherParameters  # noqa: E402
from tests import test_adi_parity as ref  # noqa: E402
from tests.test_windows_provisioning import _make_signed_spim  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "reprise-auth" / "tests" / "fixtures"

ENTROPY_RAW = bytes((i * 5 + 0x30) & 0xFF for i in range(84))


def pattern(length: int, seed: int, step: int) -> bytes:
    return bytes((seed + i * step) & 0xFF for i in range(length))


def hardware_cases() -> dict:
    cases = []
    specs = [
        (bytes(range(20)), pattern(128, 0x05, 0x0D), pattern(128, 0x9A, 0x03)),
        (pattern(20, 0x42, 0x11), pattern(128, 0x00, 0x01), pattern(128, 0xFF, 0x02)),
        (bytes([0xAB]) * 20, pattern(128, 0x77, 0x09), pattern(128, 0x10, 0x1F)),
    ]
    for hardware_hash, seed_parameters, mixer_parameters in specs:
        seed = provisioning_hardware.make_provisioning_hardware_seed(
            hardware_hash, seed_parameters
        )
        mixed = provisioning_hardware.mix_provisioning_hardware_seed(
            seed, mixer_parameters
        )
        cases.append(
            {
                "hardware_hash": hardware_hash.hex(),
                "seed_parameters": seed_parameters.hex(),
                "mixer_parameters": mixer_parameters.hex(),
                "seed": seed.hex(),
                "mixed": mixed.hex(),
            }
        )
    digests = []
    digest_specs = [
        (bytes(range(20)), pattern(256, 0x31, 0x07)),
        (pattern(20, 0xFE, 0x03), pattern(256, 0x00, 0x05)),
    ]
    for hardware_hash, parameters in digest_specs:
        digests.append(
            {
                "hardware_hash": hardware_hash.hex(),
                "parameters": parameters.hex(),
                "digest": provisioning_hardware.make_provisioning_hardware_digest(
                    hardware_hash, parameters
                ).hex(),
            }
        )
    return {"cases": cases, "digests": digests}


def message_cases() -> dict:
    entropy = BodyEntropy(
        ENTROPY_RAW[:32], ENTROPY_RAW[32:52], ENTROPY_RAW[52:72], ENTROPY_RAW[72:84]
    )
    material = pattern(32, 0x17, 0x0B)
    device_tag = pattern(20, 0x41, 0x07)
    dsid = 0x0123456789ABCDEF
    seconds = 1743703500
    body = provisioning_messages.make_body(material, device_tag, entropy, dsid, seconds, 2)

    cipher = CipherParameters(key=pattern(16, 0xA1, 0x03), iv=pattern(16, 0x51, 0x05), input_mask=pattern(16, 0x91, 0x07))
    input_block = pattern(32, 0x11, 0x0D)
    encrypted_input = provisioning_messages.encrypt_input(input_block, cipher)

    nonce = pattern(16, 0xC0, 0x03)
    response = pattern(192, 0x21, 0x09)
    echoed = pattern(60, 0x31, 0x0B)
    cpim = provisioning_messages.assemble_cpim(nonce, response, echoed)

    digest_ct = pattern(16, 0x77, 0x05)
    digest_key = pattern(16, 0xE5, 0x0D)
    decrypted_digest = provisioning_messages.decrypt_digest_parameter(digest_ct, digest_key)

    payload_ct = pattern(160, 0x13, 0x11)
    parameter = pattern(16, 0x29, 0x03)
    suffix = pattern(24, 0x37, 0x05)
    digest = provisioning_messages.payload_digest(payload_ct, parameter, suffix)
    payload = provisioning_messages.make_payload(payload_ct, parameter, suffix)

    response_key = pattern(16, 0x9B, 0x07)
    plaintext = pattern(160, 0x43, 0x0D)
    response_body = provisioning_messages.encrypt_response_body(plaintext, response_key, nonce)

    return {
        "entropy": ENTROPY_RAW.hex(),
        "body": {
            "encrypted_material": material.hex(),
            "device_tag": device_tag.hex(),
            "dsid": dsid,
            "seconds": seconds,
            "platform": 2,
            "out": body.hex(),
        },
        "encrypt_input": {
            "key": cipher.key.hex(),
            "iv": cipher.iv.hex(),
            "input_mask": cipher.input_mask.hex(),
            "data": input_block.hex(),
            "out": encrypted_input.hex(),
        },
        "assemble_cpim": {
            "nonce": nonce.hex(),
            "response": response.hex(),
            "echoed": echoed.hex(),
            "out": cpim.hex(),
        },
        "decrypt_digest_parameter": {
            "ciphertext": digest_ct.hex(),
            "key": digest_key.hex(),
            "out": decrypted_digest.hex(),
        },
        "payload": {
            "ciphertext": payload_ct.hex(),
            "parameter": parameter.hex(),
            "suffix": suffix.hex(),
            "digest": digest.hex(),
            "out": payload.hex(),
        },
        "encrypt_response_body": {
            "plaintext": plaintext.hex(),
            "key": response_key.hex(),
            "nonce": nonce.hex(),
            "out": response_body.hex(),
        },
    }


def _codec_to_json(codec) -> dict:
    return {
        "offset": codec.offset,
        "basis_offset": codec.basis_offset.hex(),
        "columns": [
            {
                "source_byte": column.source_byte,
                "row_mask": column.row_mask,
                "column_map": column.column_map.hex(),
            }
            for column in codec.columns
        ],
    }


def _response_key_to_json(response_key) -> dict:
    return {
        "input_matrix_codecs": [_codec_to_json(codec) for codec in response_key.input_matrix_codecs],
        "encoded_key_maps": [item.hex() for item in response_key.encoded_key_maps],
        "decoded_key_maps": [item.hex() for item in response_key.decoded_key_maps],
        "round_key_masks": response_key.round_key_masks.hex(),
    }


def _state_to_json(state) -> dict:
    return {
        "profile": state.profile,
        "profile_data": state.profile_data.hex(),
        "secondary": state.secondary.hex(),
        "encrypted_seed": state.encrypted_seed.hex(),
        "seed": state.seed().hex(),
        "extra_data": state.extra_data.hex(),
    }


def session_cases() -> dict:
    start = provisioning_session.parse_start_parameters()
    end = provisioning_session.parse_end_parameters()
    selector_key, selector_iv = provisioning_session.parse_selector_source()

    nonce = ref.ENT_NONCE
    seconds = ref.PROV_SECONDS
    entropy = ref.ENT_BODY

    payload_key = provisioning.derive_end_payload_key(
        ref.REF_SPIM[8:248],
        ref.TRUST_KEY,
        provisioning_session._end_packet_parameters(end).payload,
    )

    store = provisioning_session.StoreProvisioningSession(
        ref.REF_SPIM, ref.ENT_SELECTOR, ref.HW_HASH, entropy, nonce, seconds
    )
    store_state = store.finish(ref.REF_STORE_PTM, ref.TRUST_KEY)

    gsa = []
    for platform, cpim, ptm in [
        (provisioning_session.PLATFORM_MAC, ref.REF_MAC_CPIM, ref.REF_MAC_PTM),
        (provisioning_session.PLATFORM_WINDOWS, ref.REF_WIN_CPIM, ref.REF_WIN_PTM),
        (provisioning_session.PLATFORM_ANDROID, ref.REF_ANDROID_CPIM, ref.REF_ANDROID_PTM),
    ]:
        session = provisioning_session.GrandSlamProvisioningSession(
            ref.REF_SPIM, ref.ENT_SELECTOR, ref.HW_HASH, entropy, nonce, seconds, platform=platform
        )
        assert session.request() == cpim
        state = session.finish(ptm, ref.TRUST_KEY)
        gsa.append(
            {
                "platform": platform,
                "request": cpim.hex(),
                "ptm": ptm.hex(),
                "state": _state_to_json(state),
            }
        )

    tampered = bytearray(ref.REF_SPIM)
    tampered[324] ^= 0xFF

    return {
        "start": {
            "selector": {
                "key": start.selector.key.hex(),
                "iv": start.selector.iv.hex(),
                "input_mask": start.selector.input_mask.hex(),
            },
            "hardware": start.hardware.hex(),
            "spim": {"key": start.spim.key.hex(), "iv": start.spim.iv.hex()},
            "response_key": _response_key_to_json(start.response_key),
            "hash_suffix": start.hash_suffix.hex(),
            "digest_key": start.digest_key.hex(),
        },
        "end": {
            "spim": {"key": end.spim.key.hex(), "iv": end.spim.iv.hex()},
            "response_key": _response_key_to_json(end.response_key),
            "key_derivation_key": end.key_derivation_key.hex(),
            "authentication_key": end.authentication_key.hex(),
        },
        "selector_source": {"key": selector_key.hex(), "iv": selector_iv.hex()},
        "selector_input": provisioning_session.make_selector_input(
            provisioning_session.take_selector_entropy(ref.ENT_SELECTOR),
            selector_key,
            selector_iv,
            start.selector.input_mask,
        ).hex(),
        "hardware_tag": provisioning_session.hardware_tag(ref.HW_HASH, start.hardware).hex(),
        "entropy": ref.ENT_BODY_RAW.hex(),
        "selector_random": ref.ENT_SELECTOR.hex(),
        "hardware_hash": ref.HW_HASH.hex(),
        "nonce": nonce.hex(),
        "seconds": seconds,
        "trust_key": ref.TRUST_KEY.hex(),
        "challenge": ref.REF_SPIM.hex(),
        "challenge_verified": provisioning_session.verify_challenge(
            ref.REF_SPIM, end.authentication_key
        ),
        "challenge_tampered_verified": provisioning_session.verify_challenge(
            bytes(tampered), end.authentication_key
        ),
        "payload_key": payload_key.hex(),
        "store": {
            "request": store.request().hex(),
            "ptm": ref.REF_STORE_PTM.hex(),
            "state": _state_to_json(store_state),
        },
        "windows_mock": {
            "target_key": pattern(16, 0x01, 0x05).hex(),
            "spim": _make_signed_spim(pattern(16, 0x01, 0x05), seed_prefix="win-http").hex(),
        },
        "gsa": gsa,
    }


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    data = {
        "hardware": hardware_cases(),
        "messages": message_cases(),
        "session": session_cases(),
    }
    (OUT / "provisioning_vectors.json").write_text(
        json.dumps(data, indent=2) + "\n", encoding="utf-8"
    )
    print(f"wrote {OUT / 'provisioning_vectors.json'}")


if __name__ == "__main__":
    main()
