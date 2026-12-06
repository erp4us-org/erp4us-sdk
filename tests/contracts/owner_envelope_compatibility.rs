use erp4us_messaging::{Contract, Envelope, Error, HeaderMap};
use serde_json::Value;

fn check<T: Contract>(decode: impl Fn(&str, &HeaderMap, &[u8]) -> Result<Envelope<T>, Error>) {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("sdk_owner_envelope_cases.json")).unwrap();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut headers = HeaderMap::new();
        for (key, value) in case["headers"].as_object().unwrap() {
            headers.append(key.as_str(), value.as_str().unwrap());
        }
        let result = decode(
            case["subject"].as_str().unwrap(),
            &headers,
            case["body"].as_str().unwrap().as_bytes(),
        );
        let outcome = match result {
            Ok(envelope) => {
                assert_eq!(
                    serde_json::to_value(envelope).unwrap(),
                    case["knownEnvelope"],
                    "{name}: known metadata or owner payload changed",
                );
                "accepted"
            }
            Err(Error::UnsupportedProtocol) => "unsupportedProtocol",
            Err(Error::UnsupportedSchema) => "unsupportedSchema",
            Err(error) => panic!("{name}: unexpected error: {error}"),
        };
        assert_eq!(outcome, case["outcome"].as_str().unwrap(), "{name}");
    }
}
