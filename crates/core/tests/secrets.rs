use tdl_core::{FileInfo, Message, Secrets, Store};

fn text(id: i64, text: &str) -> Message {
    Message {
        id,
        date: id * 60,
        text: text.into(),
        ..Message::default()
    }
}

fn file(id: i64, name: &str) -> Message {
    Message {
        file: Some(FileInfo {
            name: name.into(),
            size: 1,
        }),
        ..text(id, "")
    }
}

#[test]
fn primero_las_mas_probables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("indice.db");
    let mut store = Store::open(&path).unwrap();
    for chat in [-1, -2] {
        store.add_chat(chat, "Cómics").unwrap();
    }
    let all = [
        text(1, "Todo lo de este canal lleva contraseña: canal"),
        text(2, "Recordad, la contraseña: canal"),
        text(90, "Saga, de Vaughan y Staples.\nPassword: saga"),
        file(91, "Saga 01.cbr"),
        file(500, "Otro 01.cbr"),
    ];
    store.upsert(-1, &all).unwrap();
    store.upsert(-2, &[text(1, "Clave: ajena")]).unwrap();
    let secrets = Secrets::open(&path).unwrap();
    let of = |chat, msg| secrets.candidates(chat, msg).unwrap();
    assert_eq!(of(-1, 91), ["saga", "canal"]);
    assert_eq!(of(-1, 500), ["canal", "saga"]);
    assert_eq!(of(-2, 7), ["ajena"]);
    // La que ha valido va delante, y en otros chats, detrás.
    secrets.keep(-1, "escrita a mano").unwrap();
    secrets.keep(-1, "canal").unwrap();
    assert_eq!(of(-1, 91), ["canal", "escrita a mano", "saga"]);
    assert_eq!(of(-2, 7), ["ajena", "canal", "escrita a mano"]);
    secrets.keep(-1, "escrita a mano").unwrap();
    assert_eq!(of(-1, 91)[0], "escrita a mano");
    // Si cada archivo tiene la suya, las de los demás no quitan el sitio a la de este.
    for n in 0..9 {
        secrets.keep(-1, &format!("otra {n}")).unwrap();
    }
    assert!(of(-1, 91).contains(&"saga".into()));
    store.remove_chat(-1).unwrap();
    assert_eq!(of(-2, 7), ["ajena"]);
}
