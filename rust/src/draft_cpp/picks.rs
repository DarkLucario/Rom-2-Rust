
/// `std::variant<A, B>`: one of several types, and which one. `T` is the tuple of all of them.
pub struct CppVariant<T> {
    at: usize,
    value: *mut (),
    /// How to copy the value and how to let it go.
    how: (unsafe fn(*mut ()) -> *mut (), unsafe fn(*mut ())),
    kinds: std::marker::PhantomData<T>,
}

unsafe fn cpp_picked_copy<V: Clone>(value: *mut ()) -> *mut () {
    Box::into_raw(Box::new(unsafe { (*value.cast::<V>()).clone() })).cast()
}

unsafe fn cpp_picked_drop<V>(value: *mut ()) {
    drop(unsafe { Box::from_raw(value.cast::<V>()) });
}

impl<T> CppVariant<T> {
    pub fn of<V: Clone>(at: usize, value: V) -> Self {
        Self { at, value: Box::into_raw(Box::new(value)).cast(), how: (cpp_picked_copy::<V>, cpp_picked_drop::<V>), kinds: std::marker::PhantomData }
    }
    pub fn index(&self) -> usize {
        self.at
    }
    /// The value, when it is the one of number `at`.
    pub fn get_if<V>(this: *const Self, at: usize) -> *mut V {
        if this.is_null() || unsafe { (*this).at } != at { std::ptr::null_mut() } else { unsafe { (*this).value.cast() } }
    }
    pub fn get<V>(this: *const Self, at: usize) -> *mut V {
        let value = Self::get_if::<V>(this, at);
        if value.is_null() {
            CppThrown::text(&["std::bad_variant_access", "std::exception"], "bad variant access");
        }
        value
    }
}

impl<T> Clone for CppVariant<T> {
    fn clone(&self) -> Self {
        Self { at: self.at, value: unsafe { (self.how.0)(self.value) }, how: self.how, kinds: std::marker::PhantomData }
    }
}

impl<T> Drop for CppVariant<T> {
    fn drop(&mut self) {
        unsafe { (self.how.1)(self.value) }
    }
}

unsafe impl<T: Send> Send for CppVariant<T> {}
unsafe impl<T: Sync> Sync for CppVariant<T> {}

macro_rules! cpp_first_of {
    ($($name:ident)*) => { cpp_first_of!(@ $($name)*; ); };
    (@ $next:ident $($rest:ident)*; $($seen:ident)*) => {
        impl<First: Default + Clone, $($seen),*> Default for CppVariant<(First, $($seen,)*)> {
            fn default() -> Self {
                Self::of(0, First::default())
            }
        }
        cpp_first_of!(@ $($rest)*; $($seen)* $next);
    };
    (@ ; $($seen:ident)*) => {};
}
cpp_first_of!(A B C D E F G H I J K L);

macro_rules! cpp_picked_keys {
    ($([$($n:tt $t:ident)+])*) => { $(
        impl<$($t: CppHash),+> CppHash for CppVariant<($($t,)+)> {
            fn cpp_hash(&self) -> u64 {
                match self.at { $($n => cpp_mix($n, unsafe { (*self.value.cast::<$t>()).cpp_hash() }),)+ _ => 0 }
            }
            fn cpp_same(&self, other: &Self) -> bool {
                self.at == other.at && match self.at { $($n => unsafe { (*self.value.cast::<$t>()).cpp_same(&*other.value.cast::<$t>()) },)+ _ => true }
            }
        }
    )* };
}
cpp_picked_keys!([0 A] [0 A 1 B] [0 A 1 B 2 C] [0 A 1 B 2 C 3 D]);
