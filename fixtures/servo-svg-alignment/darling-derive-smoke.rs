use std::mem::MaybeUninit;
use style_traits::ToCss as _;

#[derive(stylo_derive::ToCss)]
enum Value {
    #[css(keyword = "specified-value")]
    Keyword,
    #[css(function = "pair", comma)]
    Pair(i32, i32, #[css(skip)] bool),
}

#[test]
fn css_attributes_preserve_the_exact_serialization() {
    assert_eq!(Value::Keyword.to_css_string(), "specified-value");
    let value = Value::Pair(3, -7, true);
    assert_eq!(value.to_css_string(), "pair(3, -7)");
    assert!(matches!(value, Value::Pair(_, _, true)));
}

#[derive(Debug, PartialEq, Eq, to_shmem_derive::ToShmem)]
#[shmem(no_bounds)]
struct Record<T> {
    #[shmem(field_bound)]
    coordinates: (T, T),
}

#[test]
fn shmem_attributes_preserve_the_exact_value() {
    let mut buffer = [MaybeUninit::<u64>::uninit(); 8];
    let mut builder = unsafe {
        to_shmem::SharedMemoryBuilder::new(
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer),
        )
    };
    let value = Record {
        coordinates: (7i32, -13),
    };
    let shared = builder.write(&value).unwrap();
    assert_eq!(builder.len(), std::mem::size_of_val(&value));
    assert_eq!(unsafe { &*shared }, &value);
}
