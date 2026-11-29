//! [`boundary!`](crate::boundary): one module's table and forwarding functions
//! from signatures written once.

/// Declares what one module of an API calls in its implementation.
///
/// ```ignore
/// use crate::boundary::api;
///
/// pulsar_boundary::boundary! {
///     /// The implementation's functions for `HandleRegistry`.
///     pub struct RegistryApi via (api().registry);
///     impl HandleRegistry {
///         /// Allocate a slot pointing at `row`.
///         pub fn allocate(&mut self, row: u32) -> Handle;
///         pub fn generations(&self) -> &[u32];
///     }
/// }
/// ```
///
/// expands to `pub struct RegistryApi { pub allocate: fn(&mut HandleRegistry,
/// u32) -> Handle, .. }` and, in `impl HandleRegistry`, one `#[inline]` method
/// per signature that calls its entry. Write `free { .. }` in place of
/// `impl Type { .. }` for free functions.
///
/// Rules:
/// - Write the type's name, not `Self`, in arguments and return types (the
///   same signature is also a field of the table).
/// - When a returned reference borrows from `&self` and there is another
///   reference argument, name the lifetime: `fn get<'a>(&'a self, key: &str)
///   -> &'a T;`.
/// - Only lifetime parameters. A generic function is part of the API: write it
///   as ordinary Rust.
/// - `pub fn name(..)` arguments are `name: Type`, with no patterns.
#[macro_export]
macro_rules! boundary {
    // `unsafe` free functions: an `unsafe fn` entry and an `unsafe fn` forwarder
    // with the same contract.
    (
        $(#[$table_meta:meta])*
        pub struct $table:ident via $access:tt;
        unsafe free {
            $(
                $(#[$meta:meta])*
                $vis:vis unsafe fn $name:ident $(<$($lt:lifetime),+>)? ($($a:ident: $t:ty),* $(,)?) $(-> $ret:ty)?;
            )*
        }
    ) => {
        $(#[$table_meta])*
        pub struct $table {
            $(
                $(#[$meta])*
                pub $name: $(for<$($lt),+>)? unsafe fn($($t),*) $(-> $ret)?,
            )*
        }

        $(
            $crate::__forward_unsafe!(
                [$(#[$meta])*] [$vis] $name [$($($lt),+)?] $access ($($a: $t),*) [$($ret)?]
            );
        )*
    };
    // A type with lifetime parameters: `impl<'a> Type<'a> { .. }`. First, because
    // the next arm cannot back out of parsing `<'a>` as part of a type.
    (
        $(#[$table_meta:meta])*
        pub struct $table:ident via $access:tt;
        impl<$($ilt:lifetime),+> $ty:ty {
            $(
                $(#[$meta:meta])*
                $vis:vis fn $name:ident $(<$($lt:lifetime),+>)? ($($params:tt)*) $(-> $ret:ty)?;
            )*
        }
    ) => {
        $crate::__lifetime_table! {
            [$(#[$table_meta])*] $table $access [$($ilt),+] [$ty]
            $( { [$(#[$meta])*] [$vis] $name [$($($lt),+)?] ($($params)*) [$($ret)?] } )*
        }
    };
    (
        $(#[$table_meta:meta])*
        pub struct $table:ident via $access:tt;
        impl $ty:ty {
            $(
                $(#[$meta:meta])*
                $vis:vis fn $name:ident $(<$($lt:lifetime),+>)? ($($params:tt)*) $(-> $ret:ty)?;
            )*
        }
    ) => {
        $(#[$table_meta])*
        pub struct $table {
            $(
                $(#[$meta])*
                pub $name: $crate::__fn_type!([$($($lt),+)?] [$ty] ($($params)*) [$($ret)?]),
            )*
        }

        impl $ty {
            $(
                $crate::__forward!(
                    [$(#[$meta])*] [$vis] $name [$($($lt),+)?] $access ($($params)*) [$($ret)?]
                );
            )*
        }
    };
    (
        $(#[$table_meta:meta])*
        pub struct $table:ident via $access:tt;
        free {
            $(
                $(#[$meta:meta])*
                $vis:vis fn $name:ident $(<$($lt:lifetime),+>)? ($($params:tt)*) $(-> $ret:ty)?;
            )*
        }
    ) => {
        $(#[$table_meta])*
        pub struct $table {
            $(
                $(#[$meta])*
                pub $name: $crate::__fn_type!([$($($lt),+)?] [()] ($($params)*) [$($ret)?]),
            )*
        }

        $(
            $crate::__forward!(
                [$(#[$meta])*] [$vis] $name [$($($lt),+)?] $access ($($params)*) [$($ret)?]
            );
        )*
    };
}

/// The lifetime-parameterised form of [`boundary!`](crate::boundary): the
/// type's lifetimes are passed on as one token tree, so each entry can name
/// them beside its own.
#[doc(hidden)]
#[macro_export]
macro_rules! __lifetime_table {
    (
        [$($table_meta:tt)*] $table:ident $access:tt $ilts:tt [$ty:ty]
        $( { [$($attr:tt)*] [$vis:vis] $name:ident $lts:tt $params:tt $ret:tt } )*
    ) => {
        $($table_meta)*
        pub struct $table {
            $(
                $($attr)*
                pub $name: $crate::__joined_fn_type!($ilts $lts [$ty] $params $ret),
            )*
        }

        $crate::__lifetime_impl! {
            $ilts [$ty] $access
            $( { [$($attr)*] [$vis] $name $lts $params $ret } )*
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __joined_fn_type {
    ([$($ilt:lifetime),*] [$($lt:lifetime),*] $this:tt $params:tt $ret:tt) => {
        $crate::__fn_type!([$($ilt),* $(, $lt)*] $this $params $ret)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __lifetime_impl {
    (
        [$($ilt:lifetime),*] [$ty:ty] $access:tt
        $( { [$($attr:tt)*] [$vis:vis] $name:ident $lts:tt $params:tt $ret:tt } )*
    ) => {
        impl<$($ilt),*> $ty {
            $( $crate::__forward!([$($attr)*] [$vis] $name $lts $access $params $ret); )*
        }
    };
}

/// The API function that calls an `unsafe` entry.
#[doc(hidden)]
#[macro_export]
macro_rules! __forward_unsafe {
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     ($($a:ident: $t:ty),*) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis unsafe fn $name<$($lt),*>($($a: $t),*) $(-> $r)? {
            // SAFETY: the caller keeps this function's contract, which is the entry's.
            unsafe { ($access.$name)($($a),*) }
        }
    };
}

/// A signature as a function pointer type, a receiver becoming the first
/// argument.
#[doc(hidden)]
#[macro_export]
macro_rules! __fn_type {
    ([$($lt:lifetime),*] [$this:ty] (&self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn(&$this $(, $t)*) $(-> $r)?
    };
    ([$($lt:lifetime),*] [$this:ty] (&mut self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn(&mut $this $(, $t)*) $(-> $r)?
    };
    ([$($lt:lifetime),*] [$this:ty] (&$s:lifetime self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn(&$s $this $(, $t)*) $(-> $r)?
    };
    ([$($lt:lifetime),*] [$this:ty] (&$s:lifetime mut self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn(&$s mut $this $(, $t)*) $(-> $r)?
    };
    ([$($lt:lifetime),*] [$this:ty] (self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn($this $(, $t)*) $(-> $r)?
    };
    ([$($lt:lifetime),*] [$this:ty] ($($a:ident: $t:ty),* $(,)?) [$($r:ty)?]) => {
        for<$($lt),*> fn($($t),*) $(-> $r)?
    };
}

/// The API function that calls its entry.
#[doc(hidden)]
#[macro_export]
macro_rules! __forward {
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     (&self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>(&self $(, $a: $t)*) $(-> $r)? {
            ($access.$name)(self $(, $a)*)
        }
    };
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     (&mut self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>(&mut self $(, $a: $t)*) $(-> $r)? {
            ($access.$name)(self $(, $a)*)
        }
    };
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     (&$s:lifetime self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>(&$s self $(, $a: $t)*) $(-> $r)? {
            ($access.$name)(self $(, $a)*)
        }
    };
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     (&$s:lifetime mut self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>(&$s mut self $(, $a: $t)*) $(-> $r)? {
            ($access.$name)(self $(, $a)*)
        }
    };
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     (self $(, $a:ident: $t:ty)* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>(self $(, $a: $t)*) $(-> $r)? {
            ($access.$name)(self $(, $a)*)
        }
    };
    ([$($attr:tt)*] [$vis:vis] $name:ident [$($lt:lifetime),*] $access:tt
     ($($a:ident: $t:ty),* $(,)?) [$($r:ty)?]) => {
        $($attr)*
        #[inline]
        $vis fn $name<$($lt),*>($($a: $t),*) $(-> $r)? {
            ($access.$name)($($a),*)
        }
    };
}
