# v0.10.0: chatta från telefonen i en chatt som körs på datorn

Användarens uppgift (ROADMAP, 2026-12-21): mobilen ska kunna lista och öppna en befintlig chatt på
datorn, visa historiken, skicka meddelanden och se svaren live. Datorn måste vara igång. Ingen generell
kommandokörning.

## Val
- **Daemonen på VM:en är växel.** Telefonen når bara daemonen och datorn sitter bakom NAT, men datorn har
  redan en SSH-tunnel till daemonen. Datorn håller en anslutning öppen och anmäler sig (`RegisterComputer`).
  Daemonen vidarebefordrar telefonens förfrågningar till datorn och datorns händelser till telefonen.
- **Datorn bestämmer.** Telefonen skickar bara `session_id` + text (och Stop). Datorn kör turen med chattens
  egna lagrade inställningar (agent, modell, mapp, YOLO, workflow, effort) precis som om användaren skrivit i
  datorns fönster, och bara för chattar som finns i datorns databas. Inga sökvägar eller kommandon från telefonen.
- **Av/på på datorn:** Settings → *Let the phone use chats on this computer* (på som standard, gäller
  parkopplade telefoner via VM:en).
- **Offline:** är datorn inte ansluten visas chatten skrivskyddad som i dag (från sync), med "Computer offline".

## v0.12.0: starta nya chattar på datorn från telefonen
- Datorn annonserar sina **lokala projekt** (namn + sökväg) och vilka agenter/modeller/workflows den har.
  Telefonen väljer bland dem; den kan aldrig ange en egen sökväg.
- `ComputerNewChat { computer_id, project_id, provider, model, workflow, effort, yolo, text }`: datorn skapar
  chatten precis som **New chat** i fönstret och kör första turen; sedan fungerar den som andra datorchattar.
- **Full access från telefonen** kräver inställningen *Allow Full access from the phone* på datorn (av som standard).
