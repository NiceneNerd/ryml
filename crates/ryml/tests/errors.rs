//! Public error-source chaining.

use core::error::Error;

use ryml::parse::{Location, ParseError};
use ryml::{CapacityError, NodeId, ReadError, Resource, ScalarError};

#[test]
fn errors_expose_their_causes() {
    let capacity = CapacityError {
        resource: Resource::Nodes,
        required: Some(8),
    };
    let parse = ParseError {
        pos: Location::default(),
        msg: "capacity",
        capacity: Some(capacity),
    };
    assert_eq!(
        parse
            .source()
            .and_then(|err| err.downcast_ref::<CapacityError>()),
        Some(&capacity)
    );

    let read = ReadError::InvalidScalar {
        node: NodeId::ROOT,
        source: ScalarError,
    };
    assert!(read.source().is_some_and(|err| err.is::<ScalarError>()));
    assert!(
        ReadError::MissingValue { node: NodeId::ROOT }
            .source()
            .is_none()
    );
}
