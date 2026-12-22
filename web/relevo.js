// The relay example: whoever you pick answers next, and the chat stays.
const hidra = document.querySelector(".hidra");
const aviso = document.getElementById("aviso");
const quien = document.getElementById("quien");
const botones = hidra.querySelectorAll("button");

for (const boton of botones) {
  boton.addEventListener("click", () => {
    const nombre = boton.textContent;
    hidra.dataset.activo = boton.dataset.agente;
    for (const otro of botones) otro.setAttribute("aria-pressed", otro === boton);
    aviso.textContent =
      nombre === "Claude" ? "Sigues con Claude" : `${nombre} toma el relevo con la conversación`;
    quien.textContent = nombre;
  });
}
