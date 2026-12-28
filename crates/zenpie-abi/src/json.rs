use std::borrow::{Borrow, Cow};
use std::collections::BTreeMap;
use std::collections::btree_map::{self, Entry};
use std::fmt;
use std::io;
use std::ops::{Index, IndexMut};
use std::sync::LazyLock;

use deser::de::{
    Deserialize, DeserializeDriver, Deserializer as DeserDeserializer, DuplicateKeys, Sink,
    SinkHandle, default_atom,
};
use deser::ext::{ExtValue, Number as ExtNumber};
use deser::ser::{
    Emit, MapEmitter, SeqEmitter, Serialize, SerializeDriver, SerializeHandle, SerializeRef,
    Serializer as DeserSerializer,
};
use deser::{Atom, ContainerShape, Context, Error as DeserError, ErrorKind, Event, State, Text};
use deser_json::{Indent, SerializerConfig};

pub type Error = DeserError;

#[derive(Clone, Debug)]
enum NumberRepr {
    PosInt(u64),
    NegInt(i64),
    Float(f64),
}

#[derive(Clone, Debug)]
pub struct Number {
    repr: NumberRepr,
}

impl Number {
    pub fn from_f64(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self {
            repr: NumberRepr::Float(value),
        })
    }

    pub fn is_u64(&self) -> bool {
        matches!(self.repr, NumberRepr::PosInt(_))
    }

    pub fn is_i64(&self) -> bool {
        match self.repr {
            NumberRepr::PosInt(v) => v <= i64::MAX as u64,
            NumberRepr::NegInt(_) => true,
            NumberRepr::Float(_) => false,
        }
    }

    pub fn is_f64(&self) -> bool {
        matches!(self.repr, NumberRepr::Float(_))
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self.repr {
            NumberRepr::PosInt(v) => Some(v),
            NumberRepr::NegInt(v) => u64::try_from(v).ok(),
            NumberRepr::Float(_) => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.repr {
            NumberRepr::PosInt(v) => i64::try_from(v).ok(),
            NumberRepr::NegInt(v) => Some(v),
            NumberRepr::Float(_) => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self.repr {
            NumberRepr::PosInt(v) => Some(v as f64),
            NumberRepr::NegInt(v) => Some(v as f64),
            NumberRepr::Float(v) => Some(v),
        }
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (&self.repr, &other.repr) {
            (NumberRepr::PosInt(a), NumberRepr::PosInt(b)) => a == b,
            (NumberRepr::NegInt(a), NumberRepr::NegInt(b)) => a == b,
            (NumberRepr::Float(a), NumberRepr::Float(b)) => a.to_bits() == b.to_bits(),
            (NumberRepr::PosInt(a), NumberRepr::NegInt(b))
            | (NumberRepr::NegInt(b), NumberRepr::PosInt(a)) => *b >= 0 && *a == (*b as u64),
            _ => false,
        }
    }
}

impl Eq for Number {}

impl std::hash::Hash for Number {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self.repr {
            NumberRepr::PosInt(v) => {
                0u8.hash(state);
                v.hash(state);
            }
            NumberRepr::NegInt(v) => {
                if v >= 0 {
                    0u8.hash(state);
                    (v as u64).hash(state);
                } else {
                    1u8.hash(state);
                    v.hash(state);
                }
            }
            NumberRepr::Float(v) => {
                2u8.hash(state);
                v.to_bits().hash(state);
            }
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.repr {
            NumberRepr::PosInt(v) => write!(f, "{v}"),
            NumberRepr::NegInt(v) => write!(f, "{v}"),
            NumberRepr::Float(v) => write!(f, "{v}"),
        }
    }
}

macro_rules! impl_number_from_unsigned {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for Number {
                fn from(value: $ty) -> Self {
                    Self { repr: NumberRepr::PosInt(value as u64) }
                }
            }
        )*
    };
}

macro_rules! impl_number_from_signed {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for Number {
                fn from(value: $ty) -> Self {
                    let v = value as i64;
                    if v >= 0 {
                        Self { repr: NumberRepr::PosInt(v as u64) }
                    } else {
                        Self { repr: NumberRepr::NegInt(v) }
                    }
                }
            }
        )*
    };
}

impl_number_from_unsigned!(u8, u16, u32, u64, usize);
impl_number_from_signed!(i8, i16, i32, i64, isize);

impl Serialize for Number {
    fn serialize<'a>(value: &'a Self, _state: &mut State) -> Result<Emit<'a>, Error> {
        Ok(match value.repr {
            NumberRepr::PosInt(v) => Emit::Atom(Atom::U64(v)),
            NumberRepr::NegInt(v) => Emit::Atom(Atom::I64(v)),
            NumberRepr::Float(v) => Emit::Atom(Atom::F64(v)),
        })
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(NumberSink { out }, state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("a JSON number")
    }
}

struct NumberSink<'a> {
    out: &'a mut Option<Number>,
}

fn number_from_ext(ext: &ExtValue<'_>) -> Option<Number> {
    if let Some(num) = ext.downcast_value_ref::<ExtNumber>() {
        if let Ok(v) = num.as_str().parse::<u64>() {
            return Some(Number::from(v));
        }
        if let Ok(v) = num.as_str().parse::<i64>() {
            return Some(Number::from(v));
        }
        if let Some(f) = num.as_str().parse::<f64>().ok().and_then(Number::from_f64) {
            return Some(f);
        }
    }
    if let Some(&v) = ext.downcast_ref::<u128>()
        && let Ok(v) = u64::try_from(v)
    {
        return Some(Number::from(v));
    }
    if let Some(&v) = ext.downcast_ref::<i128>()
        && let Ok(v) = i64::try_from(v)
    {
        return Some(Number::from(v));
    }
    None
}

fn number_from_atom(atom: Atom<'_>) -> Result<Number, Error> {
    match atom {
        Atom::U64(v) => Ok(Number::from(v)),
        Atom::I64(v) => Ok(Number::from(v)),
        Atom::F32(v) => Number::from_f64(f64::from(v))
            .ok_or_else(|| Error::new(ErrorKind::InvalidValue, "non-finite float")),
        Atom::F64(v) => Number::from_f64(v)
            .ok_or_else(|| Error::new(ErrorKind::InvalidValue, "non-finite float")),
        Atom::Ext(ext) => {
            if let Some(n) = number_from_ext(&ext) {
                return Ok(n);
            }
            match ext.fallback() {
                Atom::U64(v) => Ok(Number::from(v)),
                Atom::I64(v) => Ok(Number::from(v)),
                Atom::F32(v) => Number::from_f64(f64::from(v))
                    .ok_or_else(|| Error::new(ErrorKind::InvalidValue, "non-finite float")),
                Atom::F64(v) => Number::from_f64(v)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidValue, "non-finite float")),
                other => Err(other.unexpected_error("a JSON number")),
            }
        }
        other => Err(other.unexpected_error("a JSON number")),
    }
}

impl<'de> Sink<'de> for NumberSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(number_from_atom(atom)?);
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("a JSON number")
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Map<K = String, V = Value>(BTreeMap<K, V>);

impl Map<String, Value> {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn with_capacity(_capacity: usize) -> Self {
        Self(BTreeMap::new())
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.get(key)
    }

    pub fn get_key_value<Q>(&self, key: &Q) -> Option<(&String, &Value)>
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.get_key_value(key)
    }

    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Value>
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.get_mut(key)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.contains_key(key)
    }

    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        self.0.insert(key, value)
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<Value>
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.remove(key)
    }

    pub fn remove_entry<Q>(&mut self, key: &Q) -> Option<(String, Value)>
    where
        String: Borrow<Q>,
        Q: ?Sized + Ord,
    {
        self.0.remove_entry(key)
    }

    pub fn append(&mut self, other: &mut Self) {
        self.0.append(&mut other.0);
    }

    pub fn entry<S: Into<String>>(&mut self, key: S) -> Entry<'_, String, Value> {
        self.0.entry(key.into())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> btree_map::Iter<'_, String, Value> {
        self.0.iter()
    }

    pub fn iter_mut(&mut self) -> btree_map::IterMut<'_, String, Value> {
        self.0.iter_mut()
    }

    pub fn keys(&self) -> btree_map::Keys<'_, String, Value> {
        self.0.keys()
    }

    pub fn values(&self) -> btree_map::Values<'_, String, Value> {
        self.0.values()
    }

    pub fn values_mut(&mut self) -> btree_map::ValuesMut<'_, String, Value> {
        self.0.values_mut()
    }

    pub fn retain<F>(&mut self, f: F)
    where
        F: FnMut(&String, &mut Value) -> bool,
    {
        self.0.retain(f);
    }
}

impl<Q> Index<&Q> for Map<String, Value>
where
    String: Borrow<Q>,
    Q: ?Sized + Ord,
{
    type Output = Value;

    fn index(&self, index: &Q) -> &Value {
        self.0.get(index).unwrap_or(&NULL)
    }
}

impl<Q> IndexMut<&Q> for Map<String, Value>
where
    String: Borrow<Q>,
    Q: ?Sized + Ord + ToOwned<Owned = String>,
{
    fn index_mut(&mut self, index: &Q) -> &mut Value {
        if self.0.contains_key(index) {
            return self.0.get_mut(index).expect("checked");
        }
        self.0.entry(index.to_owned()).or_insert(Value::Null)
    }
}

impl IntoIterator for Map<String, Value> {
    type Item = (String, Value);
    type IntoIter = btree_map::IntoIter<String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Map<String, Value> {
    type Item = (&'a String, &'a Value);
    type IntoIter = btree_map::Iter<'a, String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a mut Map<String, Value> {
    type Item = (&'a String, &'a mut Value);
    type IntoIter = btree_map::IterMut<'a, String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}

impl FromIterator<(String, Value)> for Map<String, Value> {
    fn from_iter<T: IntoIterator<Item = (String, Value)>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl Extend<(String, Value)> for Map<String, Value> {
    fn extend<T: IntoIterator<Item = (String, Value)>>(&mut self, iter: T) {
        self.0.extend(iter);
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Value>),
    Object(Map<String, Value>),
}

static NULL: Value = Value::Null;

pub trait ValueIndex: private::Sealed {
    fn index_into<'v>(&self, v: &'v Value) -> Option<&'v Value>;
    fn index_into_mut<'v>(&self, v: &'v mut Value) -> Option<&'v mut Value>;
    fn index_or_insert<'v>(&self, v: &'v mut Value) -> &'v mut Value;
}

mod private {
    pub trait Sealed {}
    impl Sealed for usize {}
    impl Sealed for str {}
    impl Sealed for String {}
    impl<T: ?Sized + Sealed> Sealed for &T {}
}

impl ValueIndex for usize {
    fn index_into<'v>(&self, v: &'v Value) -> Option<&'v Value> {
        match v {
            Value::Array(arr) => arr.get(*self),
            _ => None,
        }
    }

    fn index_into_mut<'v>(&self, v: &'v mut Value) -> Option<&'v mut Value> {
        match v {
            Value::Array(arr) => arr.get_mut(*self),
            _ => None,
        }
    }

    fn index_or_insert<'v>(&self, v: &'v mut Value) -> &'v mut Value {
        match v {
            Value::Array(arr) => &mut arr[*self],
            _ => panic!("cannot index non-array Value with usize"),
        }
    }
}

impl ValueIndex for str {
    fn index_into<'v>(&self, v: &'v Value) -> Option<&'v Value> {
        match v {
            Value::Object(map) => map.get(self),
            _ => None,
        }
    }

    fn index_into_mut<'v>(&self, v: &'v mut Value) -> Option<&'v mut Value> {
        match v {
            Value::Object(map) => map.get_mut(self),
            _ => None,
        }
    }

    fn index_or_insert<'v>(&self, v: &'v mut Value) -> &'v mut Value {
        if matches!(v, Value::Null) {
            *v = Value::Object(Map::new());
        }
        match v {
            Value::Object(map) => &mut map[self],
            _ => panic!("cannot index non-object Value with str"),
        }
    }
}

impl ValueIndex for String {
    fn index_into<'v>(&self, v: &'v Value) -> Option<&'v Value> {
        self.as_str().index_into(v)
    }

    fn index_into_mut<'v>(&self, v: &'v mut Value) -> Option<&'v mut Value> {
        self.as_str().index_into_mut(v)
    }

    fn index_or_insert<'v>(&self, v: &'v mut Value) -> &'v mut Value {
        self.as_str().index_or_insert(v)
    }
}

impl<T: ?Sized + ValueIndex> ValueIndex for &T {
    fn index_into<'v>(&self, v: &'v Value) -> Option<&'v Value> {
        (**self).index_into(v)
    }

    fn index_into_mut<'v>(&self, v: &'v mut Value) -> Option<&'v mut Value> {
        (**self).index_into_mut(v)
    }

    fn index_or_insert<'v>(&self, v: &'v mut Value) -> &'v mut Value {
        (**self).index_or_insert(v)
    }
}

impl<I: ValueIndex> Index<I> for Value {
    type Output = Value;

    fn index(&self, index: I) -> &Value {
        index.index_into(self).unwrap_or(&NULL)
    }
}

impl<I: ValueIndex> IndexMut<I> for Value {
    fn index_mut(&mut self, index: I) -> &mut Value {
        index.index_or_insert(self)
    }
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_boolean(&self) -> bool {
        matches!(self, Self::Bool(_))
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Self::Array(_))
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Self::Object(_))
    }

    pub fn is_u64(&self) -> bool {
        matches!(self, Self::Number(n) if n.is_u64())
    }

    pub fn is_i64(&self) -> bool {
        matches!(self, Self::Number(n) if n.is_i64())
    }

    pub fn is_f64(&self) -> bool {
        matches!(self, Self::Number(n) if n.is_f64())
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => n.as_u64(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(n) => n.as_i64(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => n.as_f64(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Map<String, Value>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Map<String, Value>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn get<I: ValueIndex>(&self, index: I) -> Option<&Value> {
        index.index_into(self)
    }

    pub fn get_mut<I: ValueIndex>(&mut self, index: I) -> Option<&mut Value> {
        index.index_into_mut(self)
    }

    pub fn take(&mut self) -> Value {
        std::mem::take(self)
    }

    pub fn pointer(&self, pointer: &str) -> Option<&Value> {
        if pointer.is_empty() {
            return Some(self);
        }
        if !pointer.starts_with('/') {
            return None;
        }
        pointer.split('/').skip(1).try_fold(self, |target, raw| {
            let token = unescape_pointer_token(raw);
            match target {
                Value::Object(map) => map.get(token.as_ref()),
                Value::Array(list) => parse_pointer_index(token.as_ref()).and_then(|i| list.get(i)),
                _ => None,
            }
        })
    }

    pub fn pointer_mut(&mut self, pointer: &str) -> Option<&mut Value> {
        if pointer.is_empty() {
            return Some(self);
        }
        if !pointer.starts_with('/') {
            return None;
        }
        pointer.split('/').skip(1).try_fold(self, |target, raw| {
            let token = unescape_pointer_token(raw);
            match target {
                Value::Object(map) => map.get_mut(token.as_ref()),
                Value::Array(list) => {
                    parse_pointer_index(token.as_ref()).and_then(|i| list.get_mut(i))
                }
                _ => None,
            }
        })
    }
}

fn unescape_pointer_token(token: &str) -> Cow<'_, str> {
    if token.contains('~') {
        Cow::Owned(token.replace("~1", "/").replace("~0", "~"))
    } else {
        Cow::Borrowed(token)
    }
}

fn parse_pointer_index(s: &str) -> Option<usize> {
    if s.starts_with('+') || (s.starts_with('0') && s.len() != 1) {
        return None;
    }
    s.parse().ok()
}

impl PartialEq<str> for Value {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == Some(other)
    }
}

impl PartialEq<&str> for Value {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == Some(*other)
    }
}

impl PartialEq<String> for Value {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == Some(other.as_str())
    }
}

impl PartialEq<bool> for Value {
    fn eq(&self, other: &bool) -> bool {
        self.as_bool() == Some(*other)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match to_string(self) {
            Ok(s) => f.write_str(&s),
            Err(_) => Err(fmt::Error),
        }
    }
}

impl From<()> for Value {
    fn from(_: ()) -> Self {
        Self::Null
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<Number> for Value {
    fn from(value: Number) -> Self {
        Self::Number(value)
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::String(value.to_string())
    }
}

impl From<&String> for Value {
    fn from(value: &String) -> Self {
        Self::String(value.clone())
    }
}

impl From<Cow<'_, str>> for Value {
    fn from(value: Cow<'_, str>) -> Self {
        Self::String(value.into_owned())
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Number::from_f64(f64::from(value)).map_or(Self::Null, Self::Number)
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Number::from_f64(value).map_or(Self::Null, Self::Number)
    }
}

macro_rules! impl_value_from_int {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for Value {
                fn from(value: $ty) -> Self {
                    Self::Number(Number::from(value))
                }
            }
        )*
    };
}

impl_value_from_int!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(value: Vec<T>) -> Self {
        Self::Array(value.into_iter().map(Into::into).collect())
    }
}

impl<T: Clone + Into<Value>> From<&[T]> for Value {
    fn from(value: &[T]) -> Self {
        Self::Array(value.iter().cloned().map(Into::into).collect())
    }
}

impl From<Map<String, Value>> for Value {
    fn from(value: Map<String, Value>) -> Self {
        Self::Object(value)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(v) => v.into(),
            None => Self::Null,
        }
    }
}

impl Serialize for Value {
    fn serialize<'a>(value: &'a Self, state: &mut State) -> Result<Emit<'a>, Error> {
        Ok(match value {
            Self::Null => Emit::Atom(Atom::Null),
            Self::Bool(v) => Emit::Atom(Atom::Bool(*v)),
            Self::Number(n) => return Number::serialize(n, state),
            Self::String(s) => Emit::Atom(Atom::Str(Text::borrowed(s))),
            Self::Array(arr) => Emit::seq(ValueSeqIter(arr.iter()), state),
            Self::Object(map) => return Map::serialize(map, state),
        })
    }

    fn container_shape(value: &Self) -> ContainerShape {
        match value {
            Self::Array(arr) => ContainerShape::with_len(arr.len()),
            Self::Object(map) => Map::container_shape(map),
            _ => ContainerShape::new(),
        }
    }

    fn is_optional(value: &Self) -> bool {
        matches!(value, Self::Null)
    }
}

struct ValueSeqIter<'a>(std::slice::Iter<'a, Value>);

impl SeqEmitter for ValueSeqIter<'_> {
    fn next(&mut self, _state: &mut State) -> Result<Option<SerializeHandle<'_>>, Error> {
        Ok(self.0.next().map(SerializeHandle::to))
    }
}

impl Serialize for Map<String, Value> {
    fn serialize<'a>(value: &'a Self, state: &mut State) -> Result<Emit<'a>, Error> {
        Ok(Emit::map(
            JsonMapIter {
                iter: value.0.iter(),
                value: None,
            },
            state,
        ))
    }

    fn container_shape(value: &Self) -> ContainerShape {
        ContainerShape::with_len(value.0.len())
    }
}

struct JsonMapIter<'a> {
    iter: btree_map::Iter<'a, String, Value>,
    value: Option<&'a Value>,
}

impl MapEmitter for JsonMapIter<'_> {
    fn next_key(&mut self, _state: &mut State) -> Result<Option<SerializeHandle<'_>>, Error> {
        Ok(self.iter.next().map(|(k, v)| {
            self.value = Some(v);
            SerializeHandle::to(k)
        }))
    }

    fn next_value(&mut self, _state: &mut State) -> Result<SerializeHandle<'_>, Error> {
        match self.value.take() {
            Some(v) => Ok(SerializeHandle::to(v)),
            None => Err(Error::new(
                ErrorKind::InvalidState,
                "next_value called before next_key",
            )),
        }
    }
}

enum Out<'a> {
    Value(&'a mut Option<Value>),
    Map(&'a mut Option<Map<String, Value>>),
}

enum Building {
    None,
    Seq(Vec<Value>),
    Map(Map<String, Value>),
}

struct ValueSink<'a> {
    out: Out<'a>,
    building: Building,
    key: Option<String>,
    slot: Option<Value>,
}

impl<'a> ValueSink<'a> {
    fn new(out: Out<'a>) -> Self {
        Self {
            out,
            building: Building::None,
            key: None,
            slot: None,
        }
    }

    fn flush(&mut self) {
        if let Some(value) = self.slot.take() {
            match self.building {
                Building::Seq(ref mut seq) => seq.push(value),
                Building::Map(ref mut map) => {
                    if let Some(key) = self.key.take() {
                        map.insert(key, value);
                    }
                }
                Building::None => {}
            }
        }
    }

    fn begin_value(&mut self) -> Result<(), Error> {
        match self.building {
            Building::Map(_) => {
                let key = self
                    .slot
                    .take()
                    .ok_or_else(|| Error::new(ErrorKind::InvalidState, "missing map key"))?;
                self.key = Some(match key {
                    Value::String(s) => s,
                    other => other.to_string(),
                });
            }
            _ => self.flush(),
        }
        Ok(())
    }
}

fn value_from_atom(atom: Atom<'_>) -> Result<Value, Error> {
    Ok(match atom {
        Atom::Null => Value::Null,
        Atom::Bool(v) => Value::Bool(v),
        Atom::U64(v) => Value::Number(Number::from(v)),
        Atom::I64(v) => Value::Number(Number::from(v)),
        Atom::F32(v) => Number::from_f64(f64::from(v)).map_or(Value::Null, Value::Number),
        Atom::F64(v) => Number::from_f64(v).map_or(Value::Null, Value::Number),
        Atom::Char(c) => Value::String(c.to_string()),
        Atom::Str(s) | Atom::Lexical(s) => Value::String(s.into_owned()),
        Atom::Bytes(b) => Value::Array(b.data().iter().map(|&x| Value::from(x)).collect()),
        Atom::Ext(ext) => {
            if let Some(n) = number_from_ext(&ext) {
                return Ok(Value::Number(n));
            }
            return value_from_atom(ext.fallback());
        }
        Atom::Implicit(imp) => match imp.value() {
            deser::ImplicitValue::Null => Value::Null,
            deser::ImplicitValue::Bool(v) => Value::Bool(v),
            deser::ImplicitValue::U64(v) => Value::Number(Number::from(v)),
            deser::ImplicitValue::I64(v) => Value::Number(Number::from(v)),
            deser::ImplicitValue::F64(v) => Number::from_f64(v).map_or(Value::Null, Value::Number),
            _ => Value::String(imp.text().to_string()),
        },
        other => return Err(other.unexpected_error("any JSON value")),
    })
}

impl<'de> Sink<'de> for ValueSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, state: &mut State) -> Result<(), Error> {
        match self.out {
            Out::Value(ref mut out) => {
                **out = Some(value_from_atom(atom)?);
                Ok(())
            }
            Out::Map(_) => default_atom(self, atom, state),
        }
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.building = Building::Map(Map::new());
        Ok(())
    }

    fn seq(&mut self, state: &mut State) -> Result<(), Error> {
        if matches!(self.out, Out::Map(_)) {
            return Err(Error::new(
                ErrorKind::InvalidType,
                "unexpected sequence, expected map",
            ));
        }
        let cap = state.container_shape().cautious_capacity::<Value>();
        self.building = Building::Seq(Vec::with_capacity(cap));
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        self.flush();
        Ok(Value::deserialize_into(&mut self.slot, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        self.begin_value()?;
        Ok(Value::deserialize_into(&mut self.slot, state))
    }

    fn value_for_key(
        &mut self,
        key: &str,
        state: &mut State,
    ) -> Result<Option<SinkHandle<'_, 'de>>, Error> {
        match self.building {
            Building::Map(_) => self.flush(),
            Building::None => self.building = Building::Map(Map::new()),
            Building::Seq(_) => return Ok(None),
        }
        self.key = Some(key.to_string());
        Ok(Some(Value::deserialize_into(&mut self.slot, state)))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        self.flush();
        match (
            &mut self.out,
            std::mem::replace(&mut self.building, Building::None),
        ) {
            (Out::Value(out), Building::None) => {
                if out.is_none() {
                    **out = Some(Value::Object(Map::new()));
                }
            }
            (Out::Map(out), Building::None) => {
                if out.is_none() {
                    **out = Some(Map::new());
                }
            }
            (Out::Value(out), Building::Seq(seq)) => **out = Some(Value::Array(seq)),
            (Out::Value(out), Building::Map(map)) => **out = Some(Value::Object(map)),
            (Out::Map(out), Building::Map(map)) => **out = Some(map),
            (Out::Map(_), Building::Seq(_)) => unreachable!(),
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed(match self.out {
            Out::Value(_) => "any JSON value",
            Out::Map(_) => "a JSON object",
        })
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(ValueSink::new(Out::Value(out)), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("any JSON value")
    }
}

impl<'de> Deserialize<'de> for Map<String, Value> {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(ValueSink::new(Out::Map(out)), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("a JSON object")
    }
}

enum DriveFrame<'a> {
    Seq(std::slice::Iter<'a, Value>),
    Map(btree_map::Iter<'a, String, Value>, Option<&'a Value>),
}

struct ValueDeserializer<'a> {
    value: &'a Value,
}

impl<'de> DeserDeserializer<'de> for ValueDeserializer<'de> {
    fn drive(&mut self, driver: &mut DeserializeDriver<'_, 'de>) -> Result<(), Error> {
        driver.set_default_context(JSON_DE_CONTEXT.clone());
        let mut stack: Vec<DriveFrame<'de>> = Vec::new();
        let mut next = Some(self.value);
        loop {
            if let Some(value) = next.take() {
                match value {
                    Value::Null => driver.emit_borrowed(Atom::Null)?,
                    Value::Bool(v) => driver.emit_borrowed(Atom::Bool(*v))?,
                    Value::Number(n) => match n.repr {
                        NumberRepr::PosInt(v) => driver.emit_borrowed(Atom::U64(v))?,
                        NumberRepr::NegInt(v) => driver.emit_borrowed(Atom::I64(v))?,
                        NumberRepr::Float(v) => driver.emit_borrowed(Atom::F64(v))?,
                    },
                    Value::String(s) => driver.emit_borrowed(Atom::Str(Text::borrowed(s)))?,
                    Value::Array(arr) => {
                        driver.emit(Event::SeqStart(ContainerShape::with_len(arr.len())))?;
                        stack.push(DriveFrame::Seq(arr.iter()));
                    }
                    Value::Object(map) => {
                        driver.emit(Event::MapStart(ContainerShape::with_len(map.len())))?;
                        stack.push(DriveFrame::Map(map.0.iter(), None));
                    }
                }
            }
            let Some(frame) = stack.last_mut() else {
                return Ok(());
            };
            match frame {
                DriveFrame::Seq(iter) => {
                    next = iter.next();
                    if next.is_none() {
                        stack.pop();
                        driver.emit(Event::SeqEnd)?;
                    }
                }
                DriveFrame::Map(iter, pending_val) => {
                    if let Some(v) = pending_val.take() {
                        next = Some(v);
                    } else if let Some((k, v)) = iter.next() {
                        *pending_val = Some(v);
                        driver.emit_borrowed(Atom::Str(Text::borrowed(k)))?;
                    } else {
                        stack.pop();
                        driver.emit(Event::MapEnd)?;
                    }
                }
            }
        }
    }
}

enum BuildFrame {
    Seq(Vec<Value>),
    Map(Map<String, Value>, Option<String>),
}

struct ValueSerializer {
    out: Option<Value>,
}

impl ValueSerializer {
    fn push_value(&mut self, stack: &mut [BuildFrame], value: Value) {
        match stack.last_mut() {
            Some(BuildFrame::Seq(seq)) => seq.push(value),
            Some(BuildFrame::Map(map, key)) => {
                if let Some(k) = key.take() {
                    map.insert(k, value);
                } else {
                    *key = Some(match value {
                        Value::String(s) => s,
                        other => other.to_string(),
                    });
                }
            }
            None => self.out = Some(value),
        }
    }
}

impl DeserSerializer for ValueSerializer {
    fn drive(&mut self, driver: &mut SerializeDriver<'_>) -> Result<(), Error> {
        let mut stack: Vec<BuildFrame> = Vec::new();
        driver.drive(|event, _state| {
            match event {
                Event::Atom(atom) => {
                    if let Some(BuildFrame::Map(_, key @ None)) = stack.last_mut()
                        && let Atom::Str(s) | Atom::Lexical(s) = atom
                    {
                        *key = Some(s.into_owned());
                        return Ok(());
                    }
                    let v = value_from_atom(atom)?;
                    self.push_value(&mut stack, v);
                }
                Event::SeqStart(shape) => {
                    stack.push(BuildFrame::Seq(Vec::with_capacity(
                        shape.cautious_capacity::<Value>(),
                    )));
                }
                Event::MapStart(_) => {
                    stack.push(BuildFrame::Map(Map::new(), None));
                }
                Event::SeqEnd => {
                    let Some(BuildFrame::Seq(seq)) = stack.pop() else {
                        return Err(Error::new(
                            ErrorKind::InvalidState,
                            "unmatched sequence end",
                        ));
                    };
                    self.push_value(&mut stack, Value::Array(seq));
                }
                Event::MapEnd => {
                    let Some(BuildFrame::Map(map, _)) = stack.pop() else {
                        return Err(Error::new(ErrorKind::InvalidState, "unmatched map end"));
                    };
                    self.push_value(&mut stack, Value::Object(map));
                }
            }
            Ok(())
        })
    }
}

pub trait AsValueRef {
    fn as_value_ref(&self) -> &Value;
}

impl AsValueRef for Value {
    fn as_value_ref(&self) -> &Value {
        self
    }
}

impl AsValueRef for &Value {
    fn as_value_ref(&self) -> &Value {
        self
    }
}

const PRETTY_CONFIG: SerializerConfig = SerializerConfig::builder()
    .pretty(Indent::Spaces(2))
    .build();

static JSON_DE_CONTEXT: LazyLock<Context> = LazyLock::new(|| Context::with(DuplicateKeys::Last));

static JSON_DE_CONFIG: LazyLock<deser_json::DeserializerConfig> = LazyLock::new(|| {
    deser_json::DeserializerConfig::builder()
        .exact_numbers(false)
        .context(JSON_DE_CONTEXT.clone())
        .build()
});

pub fn from_str<'de, T: Deserialize<'de>>(s: &'de str) -> Result<T, Error> {
    JSON_DE_CONFIG.from_str(s)
}

pub fn from_slice<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, Error> {
    JSON_DE_CONFIG.from_slice(bytes)
}

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, Error> {
    deser_json::to_string(value)
}

pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> Result<String, Error> {
    PRETTY_CONFIG.to_string(value)
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    to_string(value).map(String::into_bytes)
}

pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    to_string_pretty(value).map(String::into_bytes)
}

pub fn to_writer<W: io::Write, T: Serialize + ?Sized>(writer: W, value: &T) -> Result<(), Error> {
    deser_json::to_writer(writer, value)
}

#[inline(never)]
fn to_value_erased(value: SerializeRef<'_>) -> Result<Value, Error> {
    let mut ser = ValueSerializer { out: None };
    DeserSerializer::serialize(&mut ser, &value)?;
    ser.out
        .ok_or_else(|| Error::new(ErrorKind::EndOfFile, "no value was serialized"))
}

#[inline(always)]
pub fn to_value<T: Serialize>(value: T) -> Result<Value, Error> {
    to_value_erased(SerializeRef::new(&value))
}

fn from_value_ref<T: for<'de> Deserialize<'de>>(value: &Value) -> Result<T, Error> {
    DeserDeserializer::deserialize(&mut ValueDeserializer { value })
}

#[inline(always)]
pub fn from_value<T: for<'de> Deserialize<'de>>(value: impl AsValueRef) -> Result<T, Error> {
    from_value_ref(value.as_value_ref())
}

#[doc(hidden)]
#[macro_export]
macro_rules! __zenpie_json {
    (@array [$($elems:expr,)*]) => {
        vec![$($elems,)*]
    };
    (@array [$($elems:expr),*]) => {
        vec![$($elems),*]
    };
    (@array [$($elems:expr,)*] null $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!(null)] $($rest)*)
    };
    (@array [$($elems:expr,)*] true $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!(true)] $($rest)*)
    };
    (@array [$($elems:expr,)*] false $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!(false)] $($rest)*)
    };
    (@array [$($elems:expr,)*] [$($array:tt)*] $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!([$($array)*])] $($rest)*)
    };
    (@array [$($elems:expr,)*] {$($map:tt)*} $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!({$($map)*})] $($rest)*)
    };
    (@array [$($elems:expr,)*] $next:expr, $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!($next),] $($rest)*)
    };
    (@array [$($elems:expr,)*] $last:expr) => {
        $crate::__zenpie_json!(@array [$($elems,)* $crate::__zenpie_json!($last)])
    };
    (@array [$($elems:expr),*] , $($rest:tt)*) => {
        $crate::__zenpie_json!(@array [$($elems,)*] $($rest)*)
    };

    (@object $object:ident () () ()) => {};
    (@object $object:ident [$($key:tt)+] ($value:expr) , $($rest:tt)*) => {
        let _ = $object.insert(($($key)+).into(), $value);
        $crate::__zenpie_json!(@object $object () ($($rest)*) ($($rest)*));
    };
    (@object $object:ident [$($key:tt)+] ($value:expr)) => {
        let _ = $object.insert(($($key)+).into(), $value);
    };
    (@object $object:ident ($($key:tt)+) (: null $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!(null)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: true $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!(true)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: false $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!(false)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: [$($array:tt)*] $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!([$($array)*])) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: {$($map:tt)*} $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!({$($map)*})) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr , $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!($value)) , $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr) $copy:tt) => {
        $crate::__zenpie_json!(@object $object [$($key)+] ($crate::__zenpie_json!($value)));
    };
    (@object $object:ident ($($key:tt)*) ($tt:tt $($rest:tt)*) $copy:tt) => {
        $crate::__zenpie_json!(@object $object ($($key)* $tt) ($($rest)*) ($($rest)*));
    };

    (null) => {
        $crate::json::Value::Null
    };
    (true) => {
        $crate::json::Value::Bool(true)
    };
    (false) => {
        $crate::json::Value::Bool(false)
    };
    ([]) => {
        $crate::json::Value::Array(Vec::new())
    };
    ([ $($tt:tt)+ ]) => {
        $crate::json::Value::Array($crate::__zenpie_json!(@array [] $($tt)+))
    };
    ({}) => {
        $crate::json::Value::Object($crate::json::Map::new())
    };
    ({ $($tt:tt)+ }) => {
        $crate::json::Value::Object({
            let mut object = $crate::json::Map::new();
            $crate::__zenpie_json!(@object object () ($($tt)+) ($($tt)+));
            object
        })
    };
    ($other:expr) => {
        $crate::json::to_value(&$other).unwrap_or($crate::json::Value::Null)
    };
}

pub use crate::__zenpie_json as json;
