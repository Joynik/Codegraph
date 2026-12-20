pub struct T;
impl T { pub fn get(&self) -> u8 { 42 } }
impl From<T> for u8 { fn from(t:T) -> u8 { t.get() } }
fn identity(x:u8)->u8 { x }
pub fn check(t:T)->u8 {
    let v = identity(t.get());
    assert_eq!(v, t.get());
    t.into()
}
