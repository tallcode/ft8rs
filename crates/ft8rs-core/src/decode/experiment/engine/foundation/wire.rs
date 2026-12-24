//! Exact LE transport for immutable FT8 inputs. No serde float narrowing.
pub(crate) trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn read(input: &mut &[u8]) -> Option<Self>;
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.put(&mut out);
        out
    }
    fn decode(mut b: &[u8]) -> Option<Self> {
        let v = Self::read(&mut b)?;
        b.is_empty().then_some(v)
    }
}
macro_rules! number { ($($t:ty),*)=>{$(
 impl Wire for $t {
 fn put(&self,o:&mut Vec<u8>){o.extend_from_slice(&self.to_le_bytes());}
 fn read(b:&mut &[u8])->Option<Self>{let (x,y)=b.split_at_checked(std::mem::size_of::<Self>())?;*b=y;Some(Self::from_le_bytes(x.try_into().ok()?))}
 }
 )*}}
number!(u8, i8, i32, u32, u64, f32, f64, i64);
impl Wire for bool {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(*self as u8)
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        match u8::read(b)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, o: &mut Vec<u8>) {
        (self.len() as u64).put(o);
        for v in self {
            v.put(o)
        }
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        let n = usize::try_from(u64::read(b)?).ok()?;
        if n > b.len() || n > 8_000_000 {
            return None;
        }
        (0..n).map(|_| T::read(b)).collect()
    }
}
impl<T: Wire, const N: usize> Wire for [T; N] {
    fn put(&self, o: &mut Vec<u8>) {
        for v in self {
            v.put(o)
        }
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        (0..N)
            .map(|_| T::read(b))
            .collect::<Option<Vec<_>>>()?
            .try_into()
            .ok()
    }
}
macro_rules! tuple { ($($t:ident:$i:tt),*)=>{
 impl<$($t:Wire),*> Wire for ($($t,)*) {
 fn put(&self,o:&mut Vec<u8>){$(self.$i.put(o);)*}
 fn read(b:&mut &[u8])->Option<Self>{Some(($($t::read(b)?,)*))}
 }}}
tuple!(A:0,B:1);
tuple!(A:0,B:1,C:2);
tuple!(A:0,B:1,C:2,D:3);
tuple!(A:0,B:1,C:2,D:3,E:4);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6);

number!(usize, isize);
impl<T: Wire> Wire for Option<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.is_some().put(o);
        if let Some(v) = self {
            v.put(o)
        }
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        Some(if bool::read(b)? {
            Some(T::read(b)?)
        } else {
            None
        })
    }
}

macro_rules! fields {
 ($ty:ty,$($f:ident),+)=>{impl $crate::foundation::wire::Wire for $ty{
 fn put(&self,o:&mut Vec<u8>){$($crate::foundation::wire::Wire::put(&self.$f,o);)*}
 fn read(b:&mut &[u8])->Option<Self>{Some(Self{$($f:$crate::foundation::wire::Wire::read(b)?,)*})}
 }}
}

pub(crate) use fields;
impl Wire for String {
    fn put(&self, o: &mut Vec<u8>) {
        self.as_bytes().to_vec().put(o)
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        String::from_utf8(Vec::read(b)?).ok()
    }
}
crate::foundation::wire::fields!(crate::flow::Point, origin, f, dt, score);
