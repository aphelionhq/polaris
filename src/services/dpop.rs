use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

pub fn is_dpop_private_jwk(jwk: &Value) -> bool {
    let Some(obj) = jwk.as_object() else {
        return false;
    };
    obj.get("kty").and_then(Value::as_str) == Some("EC")
        && obj.get("crv").and_then(Value::as_str) == Some("P-256")
        && ["x", "y", "d"]
            .iter()
            .all(|k| obj.get(*k).and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
}

pub fn sha256_b64url(text: &str) -> String {
    let d = digest(&SHA256, text.as_bytes());
    URL_SAFE_NO_PAD.encode(d.as_ref())
}

pub fn random_jti() -> String {
    let mut bytes = [0u8; 24];
    let _ = SystemRandom::new().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Generate a fresh P-256 JWK `{ kty: "EC", crv: "P-256", x, y, d }` via `ring`.
pub fn generate_dpop_key() -> Result<Value, String> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| "DPoP key generation failed".to_string())?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| "DPoP key parse failed".to_string())?;
    let pub_bytes = pair.public_key().as_ref();
    if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
        return Err("Unexpected P-256 public key layout".to_string());
    }
    let d_bytes = extract_pkcs8_p256_d(pkcs8.as_ref())
        .ok_or_else(|| "Unable to extract P-256 private scalar".to_string())?;
    Ok(json!({
        "kty": "EC",
        "crv": "P-256",
        "x": URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]),
        "y": URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]),
        "d": URL_SAFE_NO_PAD.encode(d_bytes),
    }))
}

fn extract_pkcs8_p256_d(pkcs8_der: &[u8]) -> Option<&[u8]> {
    // ring's PKCS#8 v2 ECPrivateKey ends with SEC1 OCTET STRING (0x04, 0x20, <32-byte d>)
    // inside PrivateKeyInfo; scan for tag 0x04 0x20 preceded by 0x02 0x01 0x01 (ECPrivateKey v1).
    for i in 0..pkcs8_der.len().saturating_sub(37) {
        if pkcs8_der[i] == 0x02
            && pkcs8_der[i + 1] == 0x01
            && pkcs8_der[i + 2] == 0x01
            && pkcs8_der[i + 3] == 0x04
            && pkcs8_der[i + 4] == 0x20
        {
            return Some(&pkcs8_der[i + 5..i + 37]);
        }
    }
    None
}

fn p256_keypair_from_jwk(jwk: &Value) -> Result<EcdsaKeyPair, String> {
    if !is_dpop_private_jwk(jwk) {
        return Err("Invalid DPoP P-256 JWK".to_string());
    }
    let x = URL_SAFE_NO_PAD
        .decode(jwk["x"].as_str().unwrap_or(""))
        .map_err(|_| "Invalid JWK x".to_string())?;
    let y = URL_SAFE_NO_PAD
        .decode(jwk["y"].as_str().unwrap_or(""))
        .map_err(|_| "Invalid JWK y".to_string())?;
    let d = URL_SAFE_NO_PAD
        .decode(jwk["d"].as_str().unwrap_or(""))
        .map_err(|_| "Invalid JWK d".to_string())?;
    if x.len() != 32 || y.len() != 32 || d.len() != 32 {
        return Err("P-256 JWK coordinates must be 32 bytes".to_string());
    }
    let mut pub_uncompressed = Vec::with_capacity(65);
    pub_uncompressed.push(0x04);
    pub_uncompressed.extend_from_slice(&x);
    pub_uncompressed.extend_from_slice(&y);

    // Build PKCS#8 v1 PrivateKeyInfo wrapping ECPrivateKey(v1, d, [1] BIT STRING pub)
    // AlgorithmIdentifier for id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let alg_id: &[u8] = &[
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    ];
    let mut ec_priv = Vec::with_capacity(110);
    ec_priv.extend_from_slice(&[0x30, 0x00]); // outer seq len placeholder
    ec_priv.extend_from_slice(&[0x02, 0x01, 0x01]); // version = 1
    ec_priv.extend_from_slice(&[0x04, 0x20]);
    ec_priv.extend_from_slice(&d);
    ec_priv.extend_from_slice(&[0xa1, 0x44, 0x03, 0x42, 0x00]);
    ec_priv.extend_from_slice(&pub_uncompressed);
    ec_priv[1] = (ec_priv.len() - 2) as u8;

    let mut pkcs8 = Vec::with_capacity(140);
    pkcs8.extend_from_slice(&[0x30, 0x00]);
    pkcs8.extend_from_slice(&[0x02, 0x01, 0x00]); // version = 0
    pkcs8.extend_from_slice(alg_id);
    pkcs8.push(0x04);
    pkcs8.push(ec_priv.len() as u8);
    pkcs8.extend_from_slice(&ec_priv);
    pkcs8[1] = (pkcs8.len() - 2) as u8;

    EcdsaKeyPair::from_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &pkcs8,
        &SystemRandom::new(),
    )
    .map_err(|_| "Failed to load P-256 keypair".to_string())
}

pub fn sign_dpop_proof(
    jwk: &Value,
    url: &str,
    method: &str,
    jti: Option<&str>,
    iat: Option<i64>,
    nonce: Option<&str>,
) -> Result<String, String> {
    let pair = p256_keypair_from_jwk(jwk)?;
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("Invalid DPoP url: {e}"))?;
    let htu = format!("{}{}", parsed.origin().ascii_serialization(), parsed.path());

    let pub_jwk = json!({
        "kty": "EC",
        "crv": "P-256",
        "x": jwk["x"],
        "y": jwk["y"],
    });
    let header = json!({
        "typ": "dpop+jwt",
        "alg": "ES256",
        "jwk": pub_jwk,
    });
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut claims = serde_json::Map::new();
    claims.insert("jti".into(), json!(jti.unwrap_or(&random_jti())));
    claims.insert("htm".into(), json!(method.to_ascii_uppercase()));
    claims.insert("htu".into(), json!(htu));
    claims.insert("iat".into(), json!(iat.unwrap_or(now_s)));
    if let Some(n) = nonce.filter(|s| !s.is_empty()) {
        claims.insert("nonce".into(), json!(n));
    }

    let hdr_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).map_err(|e| e.to_string())?);
    let pay_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Value::Object(claims)).map_err(|e| e.to_string())?);
    let signing_input = format!("{hdr_b64}.{pay_b64}");
    let sig = pair
        .sign(&SystemRandom::new(), signing_input.as_bytes())
        .map_err(|_| "DPoP signing failed".to_string())?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("{signing_input}.{sig_b64}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    #[test]
    fn generates_and_signs_rfc9449_dpop_proof() {
        let jwk = generate_dpop_key().unwrap();
        assert!(is_dpop_private_jwk(&jwk));
        let jwt = sign_dpop_proof(
            &jwk,
            "https://oauth2.googleapis.com/token?foo=bar#frag",
            "POST",
            Some("jti-1"),
            Some(1700000000),
            Some("srv-nonce"),
        )
        .unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let hdr: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(hdr["typ"], "dpop+jwt");
        assert_eq!(hdr["alg"], "ES256");
        assert!(hdr["jwk"].get("d").is_none());
        let pay: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(pay["htu"], "https://oauth2.googleapis.com/token");
        assert_eq!(pay["htm"], "POST");
        assert_eq!(pay["nonce"], "srv-nonce");

        let mut pub_bytes = vec![0x04];
        pub_bytes.extend_from_slice(&URL_SAFE_NO_PAD.decode(jwk["x"].as_str().unwrap()).unwrap());
        pub_bytes.extend_from_slice(&URL_SAFE_NO_PAD.decode(jwk["y"].as_str().unwrap()).unwrap());
        let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(sig_bytes.len(), 64);
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &pub_bytes)
            .verify(signing_input.as_bytes(), &sig_bytes)
            .unwrap();
    }
}
