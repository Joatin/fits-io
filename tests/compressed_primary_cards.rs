use fits_io::{
    Fits, FitsSlice,
    hdu::{ExtensionHDU, HDU, ImageHDU},
    header::Value,
    image::compression::{Compression, CompressionOptions},
};

#[test]
fn compressed_primary_cards_use_image_keyword_names()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut fits = FitsSlice::new();
    let primary = fits.primary_hdu_mut();
    primary.set_raw_images_i16(2, 2, &[&[1, 2, 3, 4]])?;
    let simple = Value::from(true).with_comment("original primary image");
    let extend = Value::from(true).with_comment("extensions allowed");
    primary.header_mut().set_card("SIMPLE", simple.clone())?;
    primary.header_mut().set_card("EXTEND", extend.clone())?;
    primary.header_mut().set_card("OBJECT", "synthetic")?;
    primary.compress(&CompressionOptions::new(Compression::Rice))?;

    let reopened = FitsSlice::from_vec(fits.to_vec()?)?;
    assert_eq!(reopened.primary_hdu().header().naxis(), Some(0));
    let Some(ExtensionHDU::Image(compressed)) = reopened.extension_hdu(0) else {
        panic!("missing compressed image extension");
    };
    let header = compressed.header();
    assert!(header.is_compressed_image());
    assert!(!header.contains_card("SIMPLE"));
    assert!(!header.contains_card("EXTEND"));
    assert_eq!(header.card("ZSIMPLE"), Some(simple));
    assert_eq!(header.card("ZEXTEND"), Some(extend));
    let image_cards: Vec<_> = header
        .card_keys()
        .filter(|key| {
            key.starts_with("ZNAXIS")
                || ["ZSIMPLE", "ZBITPIX", "ZEXTEND", "OBJECT"].contains(&key.as_str())
        })
        .collect();
    assert_eq!(
        image_cards,
        [
            "ZSIMPLE", "ZBITPIX", "ZNAXIS", "ZNAXIS1", "ZNAXIS2", "ZEXTEND", "OBJECT"
        ],
    );
    Ok(())
}
