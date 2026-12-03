macro_rules! sample {
    ($module:ident, $interface:ident, $implement:ident) => {
        pub mod $module {
            use $implement::implement;
            use $interface::interface;

            #[interface("094d70d6-5202-44b8-abb8-43860da5aca2")]
            pub unsafe trait IValue: windows_core::IUnknown {
                /// Copies one value to the native output parameter.
                fn get(&self, result: *mut u32) -> windows_core::HRESULT;
            }

            #[interface("9ca94633-344c-4f18-913d-91ddae6bee1a")]
            pub unsafe trait IExtra: IValue {
                fn tick(&self, count: u32) -> windows_core::HRESULT;
            }

            #[implement(IExtra, IValue)]
            pub struct Holder<T>(pub T)
            where
                T: Copy + 'static;
        }
    };
}

sample!(v057, x4, x1);
sample!(v058, x5, x2);
sample!(current, x6, x3);
