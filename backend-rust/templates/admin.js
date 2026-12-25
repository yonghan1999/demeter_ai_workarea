'use strict';
for (const link of document.querySelectorAll('nav a')) {
  if (link.pathname === location.pathname) link.setAttribute('aria-current', 'page');
}
document.addEventListener('submit', event => {
  const form = event.target;
  if (!form.dataset.confirm) return;
  if (form.id === 'batch' && !document.querySelector('[name=billIds]:checked')) {
    event.preventDefault();
    window.alert('请先选择账单');
    return;
  }
  if (!window.confirm('确认' + form.dataset.confirm + '？')) event.preventDefault();
});
