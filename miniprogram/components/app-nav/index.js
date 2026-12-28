Component({
  properties: {
    title: String,
    navStyle: String,
    showBack: { type: Boolean, value: true },
    close: Boolean,
    blue: Boolean,
    ledger: Boolean
  },
  methods: {
    onBack() { this.triggerEvent('back'); },
    onProfile() { this.triggerEvent('profile'); }
  }
});
