//! These tests generate and verify real Barretenberg proofs.
//!
//! They generate UltraHonkKeccak proofs from genuine witnesses and verify them through the FFI backend.
//! They execute the complete proof flow on the device.
//! Run `cargo test -p outbe-zk-backend --test barretenberg`.

use ark_ff::UniformRand;

use outbe_zk::demo_offer::{self, demo_offer_domain, DemoOfferProvable};
use outbe_zk::error::Error;
use outbe_zk::noir::demo_offer::DemoOffer;
use outbe_zk::primitive::{hash, signature};
use outbe_zk::protocol::entity::{Entity, Owned};
use outbe_zk::protocol::imt::Imt;
use outbe_zk::protocol::key::{NftSecret, Signer};
use outbe_zk::CircuitId;
use outbe_zk::Fr;
use outbe_zk::INCLUSION_DEPTH;
use outbe_zk_backend::barretenberg::{acir_bytes, prove, verify_circuit, BarretenbergHandler};

struct TestNft {
    id: Fr,
    owner: Fr,
    fields: Vec<Fr>,
}

impl Entity for TestNft {
    fn id_seed(&self) -> Result<Fr, Error> {
        Ok(self.id)
    }
    fn encode_id_body(&self, _out: &mut Vec<Fr>) -> Result<(), Error> {
        Ok(())
    }
    fn encode_body(&self, out: &mut Vec<Fr>) -> Result<(), Error> {
        out.extend_from_slice(&self.fields);
        Ok(())
    }
}
impl Owned for TestNft {
    fn owner(&self) -> Result<Fr, Error> {
        Ok(self.owner)
    }
}

#[test]
fn demo_offer_prove_verify_round_trip() {
    BarretenbergHandler::init().expect("launch initializes the handler before proof generation");
    let mut rng = ark_std::test_rng();
    let (sk, pk) = signature::keypair(&mut rng);
    let nonce = Fr::rand(&mut rng);
    let owner = hash::derive_owner(&pk, nonce).unwrap();
    let binding = hash::binding(&[3u8; 20], &[4u8; 32], 99, 0xdead).unwrap();
    let td = TestNft {
        id: owner,
        owner,
        fields: vec![Fr::from(978u64), Fr::from(100u64)],
    };
    let signer = Signer::from_secret(NftSecret::new(sk), nonce).unwrap();
    let tree = Imt::new(demo_offer_domain(), Fr::from(0u64), INCLUSION_DEPTH).unwrap();
    let path = tree.empty_inclusion_path(0);
    let (witness, public) = td
        .derive_demo_offer_witness(&mut rng, &signer, binding, &path)
        .unwrap();

    let proof = prove::<DemoOffer>(&witness, &public).expect("bb prove");
    let combined = demo_offer::encode_combined_proof(public.clone(), proof).unwrap();
    assert!(
        verify_circuit::<DemoOffer>(&combined).unwrap(),
        "valid demo offer proof must verify"
    );

    // Call native verification and statistics concurrently through the same handler.
    let acir = acir_bytes(DemoOffer::BYTECODE_B64).unwrap();
    std::thread::scope(|scope| {
        let verify = scope.spawn(|| {
            for _ in 0..2 {
                assert!(verify_circuit::<DemoOffer>(&combined).unwrap());
            }
        });
        let stats = scope.spawn(|| {
            let info = BarretenbergHandler::global().circuit_stats(acir).unwrap();
            assert!(info.num_gates_dyadic > 0);
        });
        verify.join().unwrap();
        stats.join().unwrap();
    });
    let mut tampered = combined.clone();
    tampered[4..36].fill(0);
    assert!(!verify_circuit::<DemoOffer>(&tampered).unwrap());
    assert_eq!(combined.len(), demo_offer::COMBINED_LEN);
    let decoded = demo_offer::decode_public_inputs(&combined).unwrap();
    assert_eq!(decoded.derived_owner, owner);
    assert_eq!(decoded.binding_hash, binding);
}
