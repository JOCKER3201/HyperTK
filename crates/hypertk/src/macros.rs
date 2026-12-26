// HyperTK, no upstream counterpart: the crate's internal macros.
//
// Written by the contract phase and shared by the four groups; builders do
// not edit this file (a missing feature is a contract issue).

/// Declares an element handle: `pub struct $handle(Rc<$data>)` with
/// `Clone`, `Deref<Target = $data>`, `$data: Deref<Target = Item>` (the data
/// struct must have a `pub item: Item` field), `AsRef<Item>`,
/// `From<$handle> for Item`, identity `PartialEq`/`Eq` and `Debug`.
macro_rules! element_handle {
    ($(#[$meta:meta])* $handle:ident => $data:ident) => {
        $(#[$meta])*
        #[derive(Clone)]
        pub struct $handle(pub(crate) ::std::rc::Rc<$data>);

        impl ::std::ops::Deref for $handle {
            type Target = $data;
            fn deref(&self) -> &$data {
                &self.0
            }
        }

        impl ::std::ops::Deref for $data {
            type Target = $crate::item::Item;
            fn deref(&self) -> &$crate::item::Item {
                &self.item
            }
        }

        impl ::std::convert::AsRef<$crate::item::Item> for $handle {
            fn as_ref(&self) -> &$crate::item::Item {
                &self.0.item
            }
        }

        impl ::std::convert::From<$handle> for $crate::item::Item {
            fn from(handle: $handle) -> $crate::item::Item {
                handle.0.item.clone()
            }
        }

        impl ::std::cmp::PartialEq for $handle {
            fn eq(&self, other: &Self) -> bool {
                ::std::rc::Rc::ptr_eq(&self.0, &other.0)
            }
        }

        impl ::std::cmp::Eq for $handle {}

        impl ::std::fmt::Debug for $handle {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.debug_tuple(stringify!($handle))
                    .field(&self.0.item.id())
                    .finish()
            }
        }
    };
}

/// The same for generic elements `$handle<T>` over `$data<T>` with
/// `T: Clone + PartialEq + 'static`.
macro_rules! generic_element_handle {
    ($(#[$meta:meta])* $handle:ident => $data:ident) => {
        $(#[$meta])*
        pub struct $handle<T: 'static>(pub(crate) ::std::rc::Rc<$data<T>>);

        impl<T: 'static> ::std::clone::Clone for $handle<T> {
            fn clone(&self) -> Self {
                $handle(self.0.clone())
            }
        }

        impl<T: 'static> ::std::ops::Deref for $handle<T> {
            type Target = $data<T>;
            fn deref(&self) -> &$data<T> {
                &self.0
            }
        }

        impl<T: 'static> ::std::ops::Deref for $data<T> {
            type Target = $crate::item::Item;
            fn deref(&self) -> &$crate::item::Item {
                &self.item
            }
        }

        impl<T: 'static> ::std::convert::AsRef<$crate::item::Item> for $handle<T> {
            fn as_ref(&self) -> &$crate::item::Item {
                &self.0.item
            }
        }

        impl<T: 'static> ::std::convert::From<$handle<T>> for $crate::item::Item {
            fn from(handle: $handle<T>) -> $crate::item::Item {
                handle.0.item.clone()
            }
        }

        impl<T: 'static> ::std::cmp::PartialEq for $handle<T> {
            fn eq(&self, other: &Self) -> bool {
                ::std::rc::Rc::ptr_eq(&self.0, &other.0)
            }
        }

        impl<T: 'static> ::std::cmp::Eq for $handle<T> {}

        impl<T: 'static> ::std::fmt::Debug for $handle<T> {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.debug_tuple(stringify!($handle))
                    .field(&self.0.item.id())
                    .finish()
            }
        }
    };
}

/// Declares a handler handle: `pub struct $handle(Rc<$data>)` with `Clone`,
/// `Deref<Target = $data>`, identity `PartialEq` and `Debug`.
macro_rules! handler_handle {
    ($(#[$meta:meta])* $handle:ident => $data:ident) => {
        $(#[$meta])*
        #[derive(Clone)]
        pub struct $handle(pub(crate) ::std::rc::Rc<$data>);

        impl ::std::ops::Deref for $handle {
            type Target = $data;
            fn deref(&self) -> &$data {
                &self.0
            }
        }

        impl ::std::cmp::PartialEq for $handle {
            fn eq(&self, other: &Self) -> bool {
                ::std::rc::Rc::ptr_eq(&self.0, &other.0)
            }
        }

        impl ::std::cmp::Eq for $handle {}

        impl ::std::fmt::Debug for $handle {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(stringify!($handle))
            }
        }
    };
}
