# Push-notiser till telefonen

Telefonen får en notis när en chat på VM:en eller på en ansluten dator ställer en fråga om lov,
har en plan klar eller en tur blir klar eller misslyckas, även när appen inte körs. Notiserna går
genom Firebase Cloud Messaging i ditt eget Firebase-projekt.

För chattar på en dator meddelar skrivbordsappen daemonen på VM:en (med chattens titel och id),
och daemonen skickar notisen via samma Firebase-inställning. Det kräver att datorn är på, ansluten
till VM:en och har datorreläet aktiverat. Samma 5-minutersregel gäller, besvarade frågor och
avslutade/omstartade turer notisas inte, och ett tryck på notisen öppnar datorns chatt i
mobilappen.

## När du sitter vid datorn

Medan du använder tangentbordet eller musen på en dator där skrivbordsappen är ansluten till VM:en
väntar telefonens notiser. Efter fem minuters stillhet skickas det som hänt under tiden, högst en
notis per chat, och sedan skickas allt direkt. En klar eller misslyckad tur släpps om du varit
aktiv efter att den slutade; en obesvarad fråga ligger kvar tills den besvaras. Testnotisen
skickas alltid direkt. Appen talar bara om för din egen VM hur många sekunder datorn stått orörd;
inget om det går till Google. På Linux utan X11 (till exempel Wayland) räknas bara inmatning i
appens fönster.

## Ställ in

1. Öppna [Firebase-konsolen](https://console.firebase.google.com/) och skapa ett projekt.
   Google Analytics behövs inte.
2. Lägg till en Android-app med paketnamnet `io.github.isak3233.simplecoding`.
3. Ladda ner `google-services.json` (erbjuds när appen läggs till, och finns sedan under
   *Project settings → General*).
4. Under *Project settings → Service accounts*: välj *Generate new private key* och spara filen
   som `service-account.json`. Den är hemlig. Lägg den aldrig i ett repo.
5. Skapa mappen på VM:en:

   ```sh
   mkdir -p -m 700 ~/.local/share/simplecoding/daemon/firebase
   ```

6. Kopiera dit båda filerna från din dator (byt ut `användare@vm`):

   ```sh
   scp google-services.json service-account.json användare@vm:.local/share/simplecoding/daemon/firebase/
   ```

7. Stäng nyckeln för andra användare, annars vägrar daemonen att läsa den:

   ```sh
   chmod 600 ~/.local/share/simplecoding/daemon/firebase/service-account.json
   ```

8. I appen: *Settings → Notifications*, slå på, tillåt notiser och tryck *Send test*.

Filerna läses när de behövs, så tjänsten behöver inte startas om. Körs daemonen med
`SIMPLECODING_DATA_DIR` eller `XDG_DATA_HOME` är mappen i stället `$SIMPLECODING_DATA_DIR/daemon/firebase`
respektive `$XDG_DATA_HOME/simplecoding/daemon/firebase`.

*Not set up on the VM* betyder att en fil saknas eller inte går att använda, eller att daemonen
är för gammal. Daemonens logg säger varför.

## Vad som går genom Google

Varje notis innehåller bara:

- sorten (`approval`, `plan`, `done` eller `failed`),
- chattens titel (högst 100 tecken),
- chattens id.

Titeln på en chat är början av chattens första meddelande (både på VM:en och på en ansluten
dator), så de orden går genom Google. Prompter i övrigt, svar, kod och kommandon skickas aldrig.
Nyckeln i `service-account.json` lämnar VM:en bara som signatur, till `oauth2.googleapis.com`.
