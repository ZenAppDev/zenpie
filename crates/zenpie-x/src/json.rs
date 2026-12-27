pub use zenpie_abi::json::{
    AsValueRef, Error as JsonError, Map, Number, Value, from_reader, from_slice, from_str,
    from_value, json, to_string, to_string_pretty, to_value, to_vec, to_vec_pretty, to_writer,
};

pub fn from_value_direct<T: for<'de> deser::Deserialize<'de>>(
    value: impl AsValueRef,
) -> Result<T, JsonError> {
    from_value(value)
}

pub fn to_value_direct<T: deser::Serialize>(value: T) -> Result<Value, JsonError> {
    to_value(value)
}
