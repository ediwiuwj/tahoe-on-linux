//! Traducción de errno de Linux x86-64 a Darwin. Los valores sin mapeo
//! explícito se conservan, igual que en el traductor anterior en C.
#![forbid(unsafe_code)]

pub(crate) fn a_darwin(e: i32) -> i32 {
    match e {
        11 => 35,            // EAGAIN
        35 => 11,            // EDEADLK
        36 => 63,            // ENAMETOOLONG
        37 => 77,            // ENOLCK
        38 => 78,            // ENOSYS
        39 => 66,            // ENOTEMPTY
        40 => 62,            // ELOOP
        42 => 91,            // ENOMSG
        43 => 90,            // EIDRM
        74 => 94,            // EBADMSG
        75 => 84,            // EOVERFLOW
        84 => 92,            // EILSEQ
        88..=93 => e - 50,   // ENOTSOCK a EPROTONOSUPPORT
        95 => 102,           // EOPNOTSUPP
        97..=101 => e - 50,  // EAFNOSUPPORT a ENETUNREACH
        103..=107 => e - 50, // ECONNABORTED a ENOTCONN
        110 => 60,           // ETIMEDOUT
        111 => 61,           // ECONNREFUSED
        113 => 65,           // EHOSTUNREACH
        114 => 37,           // EALREADY
        115 => 36,           // EINPROGRESS
        116 => 70,           // ESTALE
        122 => 69,           // EDQUOT
        125 => 89,           // ECANCELED
        _ => e,
    }
}

#[cfg(test)]
mod tests {
    use super::a_darwin;

    #[test]
    fn errores_comunes_y_limites() {
        for (linux, darwin) in [
            (11, 35),
            (35, 11),
            (38, 78),
            (88, 38),
            (93, 43),
            (95, 102),
            (97, 47),
            (101, 51),
            (103, 53),
            (107, 57),
            (115, 36),
            (125, 89),
        ] {
            assert_eq!(a_darwin(linux), darwin);
        }
    }

    #[test]
    fn conserva_los_valores_sin_mapeo() {
        for e in [i32::MIN, -11, 0, 1, 34, 41, 87, 94, 96, 102, 108, i32::MAX] {
            assert_eq!(a_darwin(e), e);
        }
    }
}
