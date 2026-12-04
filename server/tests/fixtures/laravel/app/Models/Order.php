<?php

namespace App\Models;

use Illuminate\Database\Eloquent\Model;

class Order extends Model
{
    protected $table = 'orders';

    protected $fillable = ['number', 'total'];

    public function items()
    {
        return $this->hasMany(OrderItem::class);
    }
}
